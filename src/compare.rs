// compare 命令：按真实同源与本地提交图比较仓库与上游（默认离线、只读）。

use crate::app::{write_json_file, write_text_file};
use crate::cli::{CommandKind, Options, OutputFormat};
use crate::gitcmd;
use crate::model::RepoInfo;
use crate::remote::{normalize_addr, sanitize_remote_url};
use crate::scan::{
    RepoDetails, discover_in_roots, read_ref_commit, read_repo_details, ref_exists, remote_url_for,
    remote_url_from_config, reset_skipped_dirs, skipped_dirs, upstream_config,
};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

const UNPUSHED_LIST_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Relation {
    Same,
    Ahead,
    Behind,
    Diverged,
    Unknown,
}

impl Relation {
    fn label(self) -> &'static str {
        match self {
            Relation::Same => "相同",
            Relation::Ahead => "领先",
            Relation::Behind => "落后",
            Relation::Diverged => "分叉",
            Relation::Unknown => "未知",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct UpstreamInfo {
    pub(crate) remote: Option<String>,
    pub(crate) merge: Option<String>,
    pub(crate) ref_name: Option<String>,
    pub(crate) exists: bool,
    pub(crate) state: String,
    pub(crate) same_source: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CompareRepo {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) kind: &'static str,
    pub(crate) branch: Option<String>,
    pub(crate) head: Option<String>,
    pub(crate) tags: Vec<String>,
    pub(crate) remote: Option<String>,
    pub(crate) upstream: UpstreamInfo,
    pub(crate) relation: Relation,
    pub(crate) ahead: Option<u32>,
    pub(crate) behind: Option<u32>,
    pub(crate) merge_base: Option<String>,
    pub(crate) unpushed_count: Option<usize>,
    pub(crate) unpushed_commits: Option<Vec<String>>,
    pub(crate) unpushed_truncated: bool,
    pub(crate) local_only_branches: Option<Vec<String>>,
    pub(crate) shallow: bool,
    pub(crate) object_store: String,
    pub(crate) object_sharing: &'static str,
    pub(crate) objects_shared_with_same_source: Option<bool>,
    pub(crate) limitations: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct CompareSummary {
    pub(crate) total: usize,
    pub(crate) same: usize,
    pub(crate) ahead: usize,
    pub(crate) behind: usize,
    pub(crate) diverged: usize,
    pub(crate) unknown: usize,
    pub(crate) unpushed_commits: usize,
    pub(crate) local_only_branches: usize,
    pub(crate) upstream_missing: usize,
    pub(crate) upstream_stale: usize,
    pub(crate) shallow_repos: usize,
    pub(crate) objects_not_shared_groups: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct CompareReport {
    pub(crate) command: &'static str,
    pub(crate) version: &'static str,
    pub(crate) offline: bool,
    pub(crate) roots: Vec<String>,
    pub(crate) skipped_dirs: usize,
    pub(crate) summary: CompareSummary,
    pub(crate) limitations: Vec<String>,
    pub(crate) repos: Vec<CompareRepo>,
}

fn git_ok(repo: &std::path::Path, args: &[&str]) -> bool {
    gitcmd::success(repo, args)
}

fn resolve_commit(repo: &std::path::Path, rev: &str) -> Option<String> {
    gitcmd::stdout(
        repo,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )
    .filter(|s| !s.is_empty())
}

struct UnpushedProbe {
    count: Option<usize>,
    commits: Option<Vec<String>>,
    truncated: bool,
    local_only_branches: Option<Vec<String>>,
    limitations: Vec<String>,
}

fn probe_unpushed(details: &RepoDetails, info: &RepoInfo) -> UnpushedProbe {
    let mut result = UnpushedProbe {
        count: None,
        commits: None,
        truncated: false,
        local_only_branches: None,
        limitations: Vec::new(),
    };
    if info.status == crate::model::BranchStatus::Invalid {
        result.limitations.push("invalid_repo".into());
        return result;
    }
    let repo = &info.path;

    // 独有本地分支：本地 refs/heads 中没有同名 remote-tracking 分支
    if let Some(local_branches) = gitcmd::lines(
        repo,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    ) {
        if let Some(remote_refs) = gitcmd::lines(
            repo,
            &["for-each-ref", "--format=%(refname)", "refs/remotes"],
        ) {
            let mut only_local = Vec::new();
            for branch in local_branches {
                let matched = remote_refs.iter().any(|r| {
                    let short = r.strip_prefix("refs/remotes/").unwrap_or(r.as_str());
                    short
                        .strip_suffix(branch.as_str())
                        .map(|prefix| prefix.ends_with('/'))
                        .unwrap_or(false)
                });
                if !matched {
                    only_local.push(branch);
                }
            }
            result.local_only_branches = Some(only_local);
        } else {
            result.limitations.push("remote_refs_unavailable".into());
        }
    } else {
        result.limitations.push("local_branches_unavailable".into());
    }

    if details.shallow {
        // 浅克隆历史不完整，无法可靠统计未推送提交
        result.limitations.push("unpushed_unknown_shallow".into());
        return result;
    }

    if info.head.is_none() {
        result.count = Some(0);
        result.commits = Some(Vec::new());
        return result;
    }

    match gitcmd::stdout(
        repo,
        &["rev-list", "--count", "--branches", "--not", "--remotes"],
    ) {
        Some(text) => match text.trim().parse::<usize>() {
            Ok(n) => result.count = Some(n),
            Err(_) => result.limitations.push("unpushed_count_unavailable".into()),
        },
        None => result.limitations.push("unpushed_count_unavailable".into()),
    }
    let limit = UNPUSHED_LIST_LIMIT.to_string();
    match gitcmd::lines(
        repo,
        &[
            "rev-list",
            "--branches",
            "--not",
            "--remotes",
            "--max-count",
            &limit,
        ],
    ) {
        Some(commits) => {
            result.truncated = result.count.map(|c| c > commits.len()).unwrap_or(false);
            result.commits = Some(commits);
        }
        None => result.limitations.push("unpushed_list_unavailable".into()),
    }
    result
}

/// 分析单个仓库的 compare 结果（doctor 也会复用其中的未推送提交/独有分支/浅克隆检测）。
pub(crate) fn analyze_repo(details: &RepoDetails) -> CompareRepo {
    let info = &details.info;
    let repo = &info.path;
    let mut limitations: Vec<String> = Vec::new();
    let mut upstream = UpstreamInfo {
        remote: None,
        merge: None,
        ref_name: None,
        exists: false,
        state: "unknown".into(),
        same_source: None,
    };
    let mut relation = Relation::Unknown;
    let mut ahead = None;
    let mut behind = None;
    let mut merge_base = None;

    if info.status == crate::model::BranchStatus::Invalid {
        limitations.push("invalid_repo".into());
    } else if info.branch.is_none() {
        upstream.state = "detached".into();
        limitations.push("detached_head".into());
    } else {
        let branch = info.branch.as_ref().unwrap();
        let primary_url =
            remote_url_from_config(&details.common_dir).map(|u| sanitize_remote_url(&u));
        let configured = upstream_config(&details.common_dir, branch);
        let (up_remote, up_merge, tracking_ref, is_configured) = if let Some(cfg) = configured {
            (
                Some(cfg.remote),
                Some(cfg.merge),
                Some(cfg.tracking_ref),
                true,
            )
        } else {
            let fallback = format!("refs/remotes/origin/{branch}");
            if ref_exists(&details.git_dir, &details.common_dir, &fallback) {
                (
                    Some("origin".to_string()),
                    Some(format!("refs/heads/{branch}")),
                    Some(fallback),
                    false,
                )
            } else {
                (None, None, None, false)
            }
        };

        upstream.remote = up_remote.clone();
        upstream.merge = up_merge;
        upstream.ref_name = tracking_ref.clone();

        if let Some(remote_name) = &up_remote {
            let remote_url =
                remote_url_for(&details.common_dir, remote_name).map(|u| sanitize_remote_url(&u));
            let same_source = match (primary_url.as_deref(), remote_url.as_deref()) {
                (Some(a), Some(b)) => Some(normalize_addr(a) == normalize_addr(b)),
                _ => None,
            };
            upstream.same_source = same_source;
            let tracking_ref = tracking_ref.as_deref().unwrap();
            let ref_present = ref_exists(&details.git_dir, &details.common_dir, tracking_ref);
            let up_commit = if ref_present {
                read_ref_commit(&details.git_dir, &details.common_dir, tracking_ref)
                    .or_else(|| resolve_commit(repo, tracking_ref))
            } else {
                None
            };
            upstream.exists = ref_present && up_commit.is_some();
            if !is_configured {
                limitations.push("upstream_config_missing".into());
            }
            if same_source == Some(false) {
                upstream.state = "stale".into();
                limitations.push("upstream_not_same_source".into());
            } else if !ref_present {
                upstream.state = "missing_ref".into();
                limitations.push("upstream_missing_ref".into());
            } else if up_commit.is_none() {
                upstream.state = "stale".into();
                limitations.push("upstream_ref_unreadable".into());
            } else {
                upstream.state = "ok".into();
            }

            if upstream.state == "ok" {
                if let (Some(head), Some(up_sha)) = (info.head.as_deref(), up_commit.as_deref()) {
                    let head_ok = git_ok(repo, &["cat-file", "-e", &format!("{head}^{{commit}}")]);
                    let up_ok = git_ok(repo, &["cat-file", "-e", &format!("{up_sha}^{{commit}}")]);
                    if !head_ok || !up_ok {
                        limitations.push("missing_objects".into());
                    } else {
                        let mb = gitcmd::stdout(repo, &["merge-base", head, up_sha])
                            .filter(|s| !s.is_empty());
                        merge_base = mb;
                        if merge_base.is_none() {
                            if git_ok(
                                repo,
                                &[
                                    "rev-list",
                                    "--left-right",
                                    "--count",
                                    &format!("{head}...{up_sha}"),
                                ],
                            ) {
                                limitations.push("unrelated_histories".into());
                            } else {
                                limitations.push("graph_unavailable".into());
                            }
                            relation = Relation::Unknown;
                        } else if details.shallow && !head.eq_ignore_ascii_case(up_sha) {
                            // 浅克隆可能缺少共同祖先之外的提交，保守标未知
                            limitations.push("shallow_clone".into());
                            relation = Relation::Unknown;
                        } else if let Some(text) = gitcmd::stdout(
                            repo,
                            &[
                                "rev-list",
                                "--left-right",
                                "--count",
                                &format!("{head}...{up_sha}"),
                            ],
                        ) {
                            let mut it = text.split_whitespace();
                            let a = it.next().and_then(|s| s.parse::<u32>().ok());
                            let b = it.next().and_then(|s| s.parse::<u32>().ok());
                            match (a, b) {
                                (Some(a), Some(b)) => {
                                    ahead = Some(a);
                                    behind = Some(b);
                                    relation = if a == 0 && b == 0 {
                                        Relation::Same
                                    } else if a > 0 && b == 0 {
                                        Relation::Ahead
                                    } else if a == 0 && b > 0 {
                                        Relation::Behind
                                    } else {
                                        Relation::Diverged
                                    };
                                    if a == 0 && b == 0 && details.shallow {
                                        limitations.push("shallow_clone_history_incomplete".into());
                                    }
                                }
                                _ => {
                                    limitations.push("graph_unavailable".into());
                                }
                            }
                        } else {
                            limitations.push("graph_unavailable".into());
                        }
                    }
                } else {
                    limitations.push("no_head_commit".into());
                }
            }
        } else {
            upstream.state = "missing_config".into();
            limitations.push("upstream_missing".into());
        }
    }

    let probe = probe_unpushed(details, info);
    limitations.extend(probe.limitations);

    let object_sharing = if !details.alternates.is_empty() {
        "alternates"
    } else if details.kind == crate::model::RepoKind::Worktree {
        "shared_worktree"
    } else {
        "independent"
    };

    CompareRepo {
        path: info.path.clone(),
        name: info.name.clone(),
        kind: match info.kind {
            crate::model::RepoKind::Normal => "normal",
            crate::model::RepoKind::Bare => "bare",
            crate::model::RepoKind::Worktree => "worktree",
            crate::model::RepoKind::Submodule => "submodule",
        },
        branch: info.branch.clone(),
        head: info.head.clone(),
        tags: info.tags.clone(),
        remote: info.remote.clone(),
        upstream,
        relation,
        ahead,
        behind,
        merge_base,
        unpushed_count: probe.count,
        unpushed_commits: probe.commits,
        unpushed_truncated: probe.truncated,
        local_only_branches: probe.local_only_branches,
        shallow: details.shallow,
        object_store: details.object_dir.display().to_string(),
        object_sharing,
        objects_shared_with_same_source: None,
        limitations,
    }
}

fn canonical_store(path: &std::path::Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn run(opts: &Options) -> Result<(), String> {
    reset_skipped_dirs();
    let paths = discover_in_roots(&opts.roots);
    let skipped = skipped_dirs();
    let mut details: Vec<RepoDetails> = paths
        .par_iter()
        .map(|p| read_repo_details(p, false))
        .collect();
    details.sort_by(|a, b| a.info.path.cmp(&b.info.path));

    let mut repos: Vec<CompareRepo> = details.par_iter().map(analyze_repo).collect();

    // 按真实同源分组，判断同源副本是否共享对象存储（worktree 共享 common dir；独立克隆不共享）
    let mut source_groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, details_item) in details.iter().enumerate() {
        if let Some(remote) = &details_item.info.remote {
            let key = normalize_addr(remote);
            if !key.is_empty() {
                source_groups.entry(key).or_default().push(idx);
            }
        }
    }
    let mut groups_sorted: Vec<(&String, &Vec<usize>)> = source_groups.iter().collect();
    groups_sorted.sort_by(|a, b| a.0.cmp(b.0));
    for (_key, idxs) in groups_sorted {
        if idxs.len() < 2 {
            continue;
        }
        let mut stores: BTreeSet<PathBuf> = BTreeSet::new();
        for &i in idxs {
            stores.insert(canonical_store(&details[i].object_dir));
        }
        let shared = stores.len() <= 1;
        for &i in idxs {
            repos[i].objects_shared_with_same_source = Some(shared);
            if !shared {
                let has_alternates = !details[i].alternates.is_empty();
                repos[i].object_sharing = if has_alternates {
                    "alternates"
                } else {
                    "independent"
                };
                if !repos[i]
                    .limitations
                    .iter()
                    .any(|l| l == "objects_not_shared_with_same_source")
                {
                    repos[i]
                        .limitations
                        .push("objects_not_shared_with_same_source".into());
                }
            }
        }
    }

    let mut summary = CompareSummary {
        total: repos.len(),
        ..CompareSummary::default()
    };
    for repo in &repos {
        match repo.relation {
            Relation::Same => summary.same += 1,
            Relation::Ahead => summary.ahead += 1,
            Relation::Behind => summary.behind += 1,
            Relation::Diverged => summary.diverged += 1,
            Relation::Unknown => summary.unknown += 1,
        }
        summary.unpushed_commits += repo.unpushed_count.unwrap_or(0);
        summary.local_only_branches += repo
            .local_only_branches
            .as_ref()
            .map(|v| v.len())
            .unwrap_or(0);
        if matches!(
            repo.upstream.state.as_str(),
            "missing_config" | "missing_ref"
        ) || repo
            .limitations
            .iter()
            .any(|l| l == "upstream_config_missing")
        {
            summary.upstream_missing += 1;
        }
        if repo.upstream.state == "stale" {
            summary.upstream_stale += 1;
        }
        if repo.shallow {
            summary.shallow_repos += 1;
        }
    }
    // 统计不共享对象的同源组数
    let mut not_shared_groups: BTreeSet<String> = BTreeSet::new();
    for (idx, repo) in repos.iter().enumerate() {
        if repo.objects_shared_with_same_source == Some(false) {
            if let Some(remote) = &repo.remote {
                not_shared_groups.insert(normalize_addr(remote));
            }
            let _ = idx;
        }
    }
    summary.objects_not_shared_groups = not_shared_groups.len();

    let report = CompareReport {
        command: CommandKind::Compare.as_str(),
        version: env!("CARGO_PKG_VERSION"),
        offline: true,
        roots: opts.roots.clone(),
        skipped_dirs: skipped,
        summary,
        limitations: vec![
            "默认离线：仅使用本地已有对象与 remote-tracking 引用，不连接远端、不 fetch；无法确认远端服务器上的最新状态或上游是否真正过期。".into(),
            "关系判定基于本地提交图（merge-base/rev-list）；浅克隆、对象缺失或历史无关时保守标记为 unknown。".into(),
            "unpushed 的提交统计以本地所有 remote-tracking 引用为已推送基线；独有本地分支以是否存在同名 remote-tracking 分支判断。".into(),
            "同源副本对象是否共享按 objects 目录是否同一路径判断（worktree 共享 common dir；独立克隆/仅部分 alternates 视为未共享）。".into(),
        ],
        repos,
    };

    let json =
        serde_json::to_string_pretty(&report).map_err(|e| format!("JSON 序列化失败：{e}"))?;
    if let Some(path) = opts.json_path.as_deref() {
        write_json_file(path, &json)?;
    }
    if let Some(path) = opts.report_path.as_deref() {
        write_text_file(path, &render_markdown(&report))?;
    }
    match opts.format {
        OutputFormat::Json => println!("{json}"),
        OutputFormat::Table | OutputFormat::Csv => {
            if let Some(path) = opts.json_path.as_deref() {
                println!("已写入 {path}");
            }
            if let Some(path) = opts.report_path.as_deref() {
                println!("已写入报告 {path}");
            }
            print_table(&report);
        }
    }
    Ok(())
}

fn pad(s: &str, width: usize) -> String {
    let w: usize = s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
    if w >= width {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(width - w))
    }
}

fn fmt_opt_num(v: Option<usize>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "?".into())
}

fn print_table(report: &CompareReport) {
    println!("扫描目录：{}", report.roots.join("  "));
    if report.skipped_dirs > 0 {
        println!(
            "跳过 {} 个无法读取的目录（权限/IO 错误）",
            report.skipped_dirs
        );
    }
    println!(
        "找到 {} 个仓库（离线比较，基于本地 remote-tracking 引用）",
        report.summary.total
    );
    println!();
    let headers = [
        "仓库",
        "分支",
        "关系",
        "领先",
        "落后",
        "未推送",
        "独有分支",
        "上游",
        "备注",
    ];
    let mut rows: Vec<Vec<String>> = Vec::new();
    for r in &report.repos {
        let upstream_state = match r.upstream.state.as_str() {
            "ok" => "正常",
            "missing_config" => "缺少配置",
            "missing_ref" => "上游引用缺失",
            "stale" => "过期/非同源",
            "detached" => "detached",
            _ => "未知",
        };
        let mut notes: Vec<&str> = Vec::new();
        if r.shallow {
            notes.push("浅克隆");
        }
        if r.objects_shared_with_same_source == Some(false) {
            notes.push("对象未共享");
        }
        for lim in &r.limitations {
            match lim.as_str() {
                "shallow_clone"
                | "shallow_clone_history_incomplete"
                | "unpushed_unknown_shallow" => {}
                "objects_not_shared_with_same_source" => {}
                "detached_head" => notes.push("detached"),
                "invalid_repo" => notes.push("读取失败"),
                "upstream_missing" | "upstream_missing_ref" => {}
                other => notes.push(other),
            }
        }
        rows.push(vec![
            r.path.display().to_string(),
            r.branch.clone().unwrap_or_else(|| "<detached>".into()),
            r.relation.label().to_string(),
            r.ahead.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
            r.behind
                .map(|v| v.to_string())
                .unwrap_or_else(|| "?".into()),
            fmt_opt_num(r.unpushed_count),
            r.local_only_branches
                .as_ref()
                .map(|v| {
                    if v.is_empty() {
                        "—".into()
                    } else {
                        v.join(",")
                    }
                })
                .unwrap_or_else(|| "?".into()),
            upstream_state.to_string(),
            if notes.is_empty() {
                "—".into()
            } else {
                notes.join("; ")
            },
        ]);
    }
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let mut w: usize = h.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
            for row in &rows {
                let cw: usize = row[i]
                    .chars()
                    .map(|c| if c.is_ascii() { 1 } else { 2 })
                    .sum();
                w = w.max(cw);
            }
            w
        })
        .collect();
    let header_line = headers
        .iter()
        .zip(&widths)
        .map(|(h, w)| pad(h, *w))
        .collect::<Vec<_>>()
        .join("  ");
    println!("{}", header_line.trim_end());
    for row in &rows {
        let line = row
            .iter()
            .zip(&widths)
            .map(|(c, w)| pad(c, *w))
            .collect::<Vec<_>>()
            .join("  ");
        println!("{}", line.trim_end());
    }
    println!();
    println!(
        "汇总：相同 {}  领先 {}  落后 {}  分叉 {}  未知 {}；未推送提交 {}；独有本地分支 {}；上游缺失 {}；上游过期 {}；浅克隆 {}；对象未共享组 {}",
        report.summary.same,
        report.summary.ahead,
        report.summary.behind,
        report.summary.diverged,
        report.summary.unknown,
        report.summary.unpushed_commits,
        report.summary.local_only_branches,
        report.summary.upstream_missing,
        report.summary.upstream_stale,
        report.summary.shallow_repos,
        report.summary.objects_not_shared_groups,
    );
    println!("局限：默认离线，不 fetch，无法确认远端最新状态；浅克隆/对象缺失/历史无关标为未知。");
    println!("凭据：remote 地址均以 *** 脱敏。");
}

fn render_markdown(report: &CompareReport) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner compare 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- 模式：离线只读（不 fetch）\n- 扫描目录：{}\n- 跳过目录：{}\n- 仓库数：{}\n\n",
        report.version,
        report.roots.join("  "),
        report.skipped_dirs,
        report.summary.total
    ));
    out.push_str("## 汇总\n\n");
    out.push_str(&format!(
        "- 相同 {} / 领先 {} / 落后 {} / 分叉 {} / 未知 {}\n- 未推送提交 {}；独有本地分支 {}；上游缺失 {}；上游过期 {}；浅克隆 {}；对象未共享组 {}\n\n",
        report.summary.same,
        report.summary.ahead,
        report.summary.behind,
        report.summary.diverged,
        report.summary.unknown,
        report.summary.unpushed_commits,
        report.summary.local_only_branches,
        report.summary.upstream_missing,
        report.summary.upstream_stale,
        report.summary.shallow_repos,
        report.summary.objects_not_shared_groups
    ));
    out.push_str("## 仓库明细\n\n");
    out.push_str("| 仓库 | 形态 | 分支 | 关系 | 领先 | 落后 | 未推送 | 独有分支 | 上游 | 对象共享 | 备注 |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for r in &report.repos {
        out.push_str(&format!(
            "| {} | {} | {} | {}({}) | {} | {} | {} | {} | {} | {} | {} |\n",
            md_escape(&r.path.display().to_string()),
            r.kind,
            md_escape(r.branch.as_deref().unwrap_or("<detached>")),
            r.relation.label(),
            format!("{:?}", r.relation).to_lowercase(),
            r.ahead.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
            r.behind
                .map(|v| v.to_string())
                .unwrap_or_else(|| "?".into()),
            fmt_opt_num(r.unpushed_count),
            r.local_only_branches
                .as_ref()
                .map(|v| if v.is_empty() {
                    "—".into()
                } else {
                    v.join(",")
                })
                .unwrap_or_else(|| "?".into()),
            r.upstream.state,
            r.object_sharing,
            md_escape(&r.limitations.join(", "))
        ));
    }
    out.push_str("\n## 局限说明\n\n");
    for l in &report.limitations {
        out.push_str(&format!("- {l}\n"));
    }
    out.push_str("\n> 所有 remote 地址中的凭据均已脱敏为 `***`。\n");
    out
}

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relation_labels() {
        assert_eq!(Relation::Same.label(), "相同");
        assert_eq!(Relation::Ahead.label(), "领先");
        assert_eq!(Relation::Behind.label(), "落后");
        assert_eq!(Relation::Diverged.label(), "分叉");
        assert_eq!(Relation::Unknown.label(), "未知");
    }

    #[test]
    fn relation_serializes_lowercase() {
        let s = serde_json::to_string(&Relation::Diverged).unwrap();
        assert_eq!(s, "\"diverged\"");
    }
}
