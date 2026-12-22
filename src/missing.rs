// missing 命令：识别 GitHub owner 扫描范围内尚未在本地克隆的仓库。
// 采用规范化完整远端地址匹配，并保留同一远端的多份本地副本。

use crate::app::{write_json_file, write_text_file};
use crate::cli::{CommandKind, Options, OutputFormat};
use crate::filter::context_for_remote;
use crate::github::{CacheInfo, GitHubRepo, OwnerFetch, RateLimit, fetch_owner};
use crate::output::{format_bytes, md_cell, print_grid, visibility_label};
use crate::remote::normalize_addr;
use crate::scan::{discover_in_roots, read_repo_info, reset_skipped_dirs, skipped_dirs};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LocalCopy {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) branch: Option<String>,
    pub(crate) head: Option<String>,
    pub(crate) remote: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MissingRepo {
    #[serde(flatten)]
    pub(crate) repo: GitHubRepo,
    pub(crate) normalized: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ClonedRepo {
    #[serde(flatten)]
    pub(crate) repo: GitHubRepo,
    pub(crate) normalized: String,
    pub(crate) copy_count: usize,
    pub(crate) copies: Vec<LocalCopy>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct OtherLocal {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) branch: Option<String>,
    pub(crate) head: Option<String>,
    pub(crate) remote: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct MissingSummary {
    pub(crate) remote_total: usize,
    pub(crate) scope_total: usize,
    pub(crate) missing_total: usize,
    pub(crate) missing_public: usize,
    pub(crate) missing_private: usize,
    pub(crate) cloned_remotes: usize,
    pub(crate) local_copies_total: usize,
    pub(crate) multi_copy_remotes: usize,
    pub(crate) other_local_repos: usize,
}

#[derive(Debug, Serialize)]
struct MissingReport {
    command: &'static str,
    mode: &'static str,
    version: &'static str,
    owner: String,
    owner_type: String,
    token_source: &'static str,
    api: &'static str,
    anonymous: bool,
    public_only: bool,
    roots: Vec<String>,
    skipped_dirs: usize,
    fetched_repos: usize,
    scope_repos: usize,
    filter: Vec<String>,
    summary_only: bool,
    partial: bool,
    list_complete: bool,
    incomplete_repos: usize,
    unfinished_repos: Vec<String>,
    cache: Option<CacheInfo>,
    rate_limit: Option<RateLimit>,
    warnings: Vec<String>,
    summary: MissingSummary,
    missing: Vec<MissingRepo>,
    cloned: Vec<ClonedRepo>,
    other_local_repos: Vec<OtherLocal>,
    limitations: Vec<String>,
}

fn api_label(api: &str, anonymous: bool) -> &'static str {
    match (api, anonymous) {
        ("rest", true) => "REST 匿名公开",
        ("rest", false) => "REST",
        (_, true) => "匿名",
        _ => "GraphQL 已认证",
    }
}

fn missing_limitations(fetched: &OwnerFetch) -> Vec<String> {
    let mut out = vec![
        if fetched.anonymous {
            "扫描范围 = 指定 owner 下的公开仓库（匿名 REST，不读取/不发送凭据、不调用 gh；再应用 --filter）；私有仓库不会出现在结果、缓存或报告中。"
                .to_string()
        } else {
            "扫描范围 = 指定 owner 下当前凭据可访问的全部公开/私有仓库（再应用 --filter）；本地扫描根目录仅用于匹配哪些仓库已克隆。"
                .to_string()
        },
        "匹配使用规范化完整远端地址（github.com/<owner>/<repo>，忽略协议、凭据、大小写与尾部 .git）；同一远端的多份本地副本全部保留在 copies 中，不合并、不丢弃。"
            .to_string(),
        "本地仓库若 remote 指向其他 host/owner、没有 remote 或 .git 异常，归入 other_local_repos（不代表对应 GitHub 仓库未克隆）。"
            .to_string(),
        "只读：不自动 clone、不 fetch、不修改本地仓库；不上传源码或凭据，输出中的 remote 地址均已脱敏。"
            .to_string(),
        "未检查本地工作区改动（dirty 过滤不适用）；远端仓库信息以查询时为准，空仓库与私有仓库处理同 languages --github。"
            .to_string(),
    ];
    if fetched.partial {
        out.push(
            "远端查询为部分结果：未完成数量见 partial、incomplete_repos 与 unfinished_repos；部分仓库语言数据未完成时 `lang` 过滤可能无法匹配它们。匿名 REST 重跑将从缓存续查并隔离匿名缓存。"
                .to_string(),
        );
    }
    if fetched.anonymous {
        out.push(
            "匿名 REST 配额较低（通常 60 次/小时），限流会给出重置/重试时间；缓存仅保存公开仓库数据且与已认证数据隔离。"
                .to_string(),
        );
    }
    out
}

pub(crate) fn run(opts: &Options) -> Result<(), String> {
    let owner = opts
        .github
        .as_deref()
        .ok_or_else(|| "missing 需要指定 --github <owner>".to_string())?;
    let fetched = fetch_owner(owner, opts.anonymous)?;
    reset_skipped_dirs();
    let paths = discover_in_roots(&opts.roots);
    let skipped = skipped_dirs();
    let mut infos: Vec<crate::model::RepoInfo> =
        paths.par_iter().map(|p| read_repo_info(p, false)).collect();
    infos.sort_by(|a, b| a.path.cmp(&b.path));

    let remote_keys: HashSet<String> = fetched.repos.iter().map(|r| r.normalized_key()).collect();
    let mut copies_by_remote: HashMap<String, Vec<LocalCopy>> = HashMap::new();
    let mut other_local: Vec<OtherLocal> = Vec::new();
    for info in infos {
        let key = info
            .remote
            .as_deref()
            .map(normalize_addr)
            .filter(|k| !k.is_empty());
        let copy = LocalCopy {
            path: info.path.clone(),
            name: info.name.clone(),
            branch: info.branch.clone(),
            head: info.head.clone(),
            remote: info.remote.clone(),
        };
        match key {
            Some(k) if remote_keys.contains(&k) => {
                copies_by_remote.entry(k).or_default().push(copy);
            }
            _ => other_local.push(OtherLocal {
                path: info.path,
                name: info.name,
                branch: info.branch,
                head: info.head,
                remote: info.remote,
            }),
        }
    }

    let mut missing: Vec<MissingRepo> = Vec::new();
    let mut cloned: Vec<ClonedRepo> = Vec::new();
    let mut scope_total = 0usize;
    for repo in &fetched.repos {
        let normalized = repo.normalized_key();
        let is_missing = !copies_by_remote.contains_key(&normalized);
        if !opts.filter.is_empty() {
            let mut ctx = context_for_remote(repo, Some(is_missing));
            ctx.state = Some(if is_missing { "missing" } else { "cloned" });
            if !opts.filter.matches(&ctx) {
                continue;
            }
        }
        scope_total += 1;
        if is_missing {
            missing.push(MissingRepo {
                repo: repo.clone(),
                normalized,
            });
        } else {
            let mut copies = copies_by_remote
                .get(&normalized)
                .cloned()
                .unwrap_or_default();
            copies.sort_by(|a, b| a.path.cmp(&b.path));
            let copy_count = copies.len();
            cloned.push(ClonedRepo {
                repo: repo.clone(),
                normalized,
                copy_count,
                copies,
            });
        }
    }

    let summary = MissingSummary {
        remote_total: fetched.repos.len(),
        scope_total,
        missing_total: missing.len(),
        missing_public: missing.iter().filter(|m| !m.repo.is_private).count(),
        missing_private: missing.iter().filter(|m| m.repo.is_private).count(),
        cloned_remotes: cloned.len(),
        local_copies_total: cloned.iter().map(|c| c.copy_count).sum(),
        multi_copy_remotes: cloned.iter().filter(|c| c.copy_count >= 2).count(),
        other_local_repos: other_local.len(),
    };

    let report = MissingReport {
        command: CommandKind::Missing.as_str(),
        mode: "github",
        version: env!("CARGO_PKG_VERSION"),
        owner: fetched.owner.clone(),
        owner_type: fetched.owner_type.clone(),
        token_source: fetched.token_source,
        api: fetched.api,
        anonymous: fetched.anonymous,
        public_only: fetched.public_only,
        roots: opts.roots.clone(),
        skipped_dirs: skipped,
        fetched_repos: fetched.repos.len(),
        scope_repos: scope_total,
        filter: opts.filter.raw().to_vec(),
        summary_only: opts.summary,
        partial: fetched.partial,
        list_complete: fetched.list_complete,
        incomplete_repos: fetched.incomplete_repos,
        unfinished_repos: fetched.unfinished_repos.clone(),
        cache: fetched.cache.clone(),
        rate_limit: fetched.rate_limit.clone(),
        warnings: fetched.warnings.clone(),
        summary,
        missing: if opts.summary {
            Vec::new()
        } else {
            missing.clone()
        },
        cloned: if opts.summary {
            Vec::new()
        } else {
            cloned.clone()
        },
        other_local_repos: if opts.summary {
            Vec::new()
        } else {
            other_local.clone()
        },
        limitations: missing_limitations(&fetched),
    };
    if fetched.partial {
        eprintln!(
            "提示：部分结果：未完成仓库语言查询 {} 个（仓库列表{}；共 {} 个仓库）",
            fetched.incomplete_repos,
            if fetched.list_complete {
                "完整"
            } else {
                "未完整"
            },
            fetched.repos.len()
        );
    }

    let json =
        serde_json::to_string_pretty(&report).map_err(|e| format!("JSON 序列化失败：{e}"))?;
    let csv = if opts.summary {
        summary_csv(&report.summary)
    } else {
        detail_csv(&missing, &cloned)
    };
    let markdown = render_markdown(&report, &missing, &cloned, &other_local);
    if let Some(path) = opts.json_path.as_deref() {
        write_json_file(path, &json)?;
    }
    if let Some(path) = opts.csv_path.as_deref() {
        write_text_file(path, &csv)?;
    }
    if let Some(path) = opts.report_path.as_deref() {
        write_text_file(path, &markdown)?;
    }
    if opts.format == OutputFormat::Table {
        if let Some(path) = opts.json_path.as_deref() {
            println!("已写入 JSON {path}");
        }
        if let Some(path) = opts.csv_path.as_deref() {
            println!("已写入 CSV {path}");
        }
        if let Some(path) = opts.report_path.as_deref() {
            println!("已写入报告 {path}");
        }
    }
    match opts.format {
        OutputFormat::Json => println!("{json}"),
        OutputFormat::Csv => print!("{csv}"),
        OutputFormat::Table => print_table(&report),
    }
    Ok(())
}

fn summary_csv(summary: &MissingSummary) -> String {
    let rows = vec![
        vec!["metric".to_string(), "value".to_string()],
        vec!["remote_total".into(), summary.remote_total.to_string()],
        vec!["scope_total".into(), summary.scope_total.to_string()],
        vec!["missing_total".into(), summary.missing_total.to_string()],
        vec!["missing_public".into(), summary.missing_public.to_string()],
        vec![
            "missing_private".into(),
            summary.missing_private.to_string(),
        ],
        vec!["cloned_remotes".into(), summary.cloned_remotes.to_string()],
        vec![
            "local_copies_total".into(),
            summary.local_copies_total.to_string(),
        ],
        vec![
            "multi_copy_remotes".into(),
            summary.multi_copy_remotes.to_string(),
        ],
        vec![
            "other_local_repos".into(),
            summary.other_local_repos.to_string(),
        ],
    ];
    crate::output::csv_document(&rows)
}

fn detail_csv(missing: &[MissingRepo], cloned: &[ClonedRepo]) -> String {
    let mut rows: Vec<Vec<String>> = vec![vec![
        "status".into(),
        "repo".into(),
        "url".into(),
        "visibility".into(),
        "fork".into(),
        "archived".into(),
        "empty".into(),
        "default_branch".into(),
        "top_language".into(),
        "total_bytes".into(),
        "copies".into(),
        "local_paths".into(),
        "normalized".into(),
    ]];
    for m in missing {
        rows.push(remote_row("missing", &m.repo, &m.normalized, 0, ""));
    }
    for c in cloned {
        let paths = c
            .copies
            .iter()
            .map(|p| p.path.display().to_string())
            .collect::<Vec<_>>()
            .join(";");
        rows.push(remote_row(
            "cloned",
            &c.repo,
            &c.normalized,
            c.copy_count,
            &paths,
        ));
    }
    crate::output::csv_document(&rows)
}

fn remote_row(
    status: &str,
    repo: &GitHubRepo,
    normalized: &str,
    copies: usize,
    local_paths: &str,
) -> Vec<String> {
    vec![
        status.to_string(),
        repo.name_with_owner.clone(),
        repo.url.clone(),
        visibility_label(repo.is_private).to_string(),
        repo.is_fork.to_string(),
        repo.is_archived.to_string(),
        repo.is_empty.to_string(),
        repo.default_branch.clone().unwrap_or_default(),
        repo.top_language.clone().unwrap_or_default(),
        repo.total_bytes.to_string(),
        copies.to_string(),
        local_paths.to_string(),
        normalized.to_string(),
    ]
}

fn print_table(report: &MissingReport) {
    println!(
        "GitHub 未克隆识别（owner：{}，类型：{}，接口：{}，凭据来源：{}）",
        report.owner,
        report.owner_type,
        api_label(report.api, report.anonymous),
        report.token_source
    );
    if report.partial {
        println!(
            "结果状态：部分结果（未完成仓库 {} 个；仓库列表{}）",
            report.incomplete_repos,
            if report.list_complete {
                "完整"
            } else {
                "未完整"
            }
        );
        if !report.unfinished_repos.is_empty() {
            println!("未完成仓库：{}", report.unfinished_repos.join("、"));
        }
    }
    if let Some(cache) = &report.cache {
        println!(
            "匿名缓存：命中 {}，续查仓库 {} 个，仓库列表续查 {}，本次已保存 {}",
            cache.hit, cache.resumed_repos, cache.resumed_repo_list, cache.saved
        );
    }
    println!("本地扫描目录：{}", report.roots.join("  "));
    if report.skipped_dirs > 0 {
        println!(
            "跳过 {} 个无法读取的目录（权限/IO 错误）",
            report.skipped_dirs
        );
    }
    println!(
        "范围：owner 可访问仓库 {} 个，筛选后 {} 个；本地已克隆远端 {} 个（副本共 {} 个，多副本远端 {} 个）；未克隆 {} 个（public {} / private {}）",
        report.summary.remote_total,
        report.summary.scope_total,
        report.summary.cloned_remotes,
        report.summary.local_copies_total,
        report.summary.multi_copy_remotes,
        report.summary.missing_total,
        report.summary.missing_public,
        report.summary.missing_private
    );
    if !report.filter.is_empty() {
        println!("过滤条件：{}", report.filter.join("  "));
    }
    for w in &report.warnings {
        println!("提示：{w}");
    }
    println!();

    if report.summary_only {
        println!("（--summary 仅输出汇总；明细见 JSON/CSV）");
    } else {
        println!("未克隆仓库（{}）：", report.missing.len());
        if report.missing.is_empty() {
            println!("  （无）");
        } else {
            let rows: Vec<Vec<String>> = report
                .missing
                .iter()
                .map(|m| {
                    let mut flags: Vec<&str> = Vec::new();
                    if m.repo.is_fork {
                        flags.push("fork");
                    }
                    if m.repo.is_archived {
                        flags.push("archived");
                    }
                    if m.repo.is_empty {
                        flags.push("empty");
                    }
                    vec![
                        m.repo.name_with_owner.clone(),
                        visibility_label(m.repo.is_private).to_string(),
                        if flags.is_empty() {
                            "—".into()
                        } else {
                            flags.join(",")
                        },
                        m.repo.top_language.clone().unwrap_or_else(|| "—".into()),
                        format_bytes(m.repo.total_bytes),
                        m.repo.url.clone(),
                    ]
                })
                .collect();
            print_grid(&["仓库", "可见性", "标记", "主语言", "字节", "URL"], &rows);
        }
        println!();
        println!("已克隆（{} 个远端）：", report.cloned.len());
        if report.cloned.is_empty() {
            println!("  （无）");
        } else {
            let rows: Vec<Vec<String>> = report
                .cloned
                .iter()
                .map(|c| {
                    vec![
                        c.repo.name_with_owner.clone(),
                        visibility_label(c.repo.is_private).to_string(),
                        c.copy_count.to_string(),
                        c.copies
                            .iter()
                            .map(|p| p.path.display().to_string())
                            .collect::<Vec<_>>()
                            .join("; "),
                    ]
                })
                .collect();
            print_grid(&["仓库", "可见性", "副本数", "本地路径"], &rows);
        }
        if !report.other_local_repos.is_empty() {
            println!();
            println!(
                "其他本地仓库（未匹配到该 owner 范围，{} 个）：",
                report.other_local_repos.len()
            );
            let rows: Vec<Vec<String>> = report
                .other_local_repos
                .iter()
                .map(|o| {
                    vec![
                        o.path.display().to_string(),
                        o.remote.clone().unwrap_or_else(|| "—".into()),
                        o.branch.clone().unwrap_or_else(|| "<detached>".into()),
                    ]
                })
                .collect();
            print_grid(&["路径", "远端（脱敏）", "分支"], &rows);
        }
    }
    println!("\n口径与限制：");
    for l in &report.limitations {
        println!("  - {l}");
    }
}

fn render_markdown(
    report: &MissingReport,
    missing: &[MissingRepo],
    cloned: &[ClonedRepo],
    other_local: &[OtherLocal],
) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner missing 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- owner：`{}`（{}）\n- 接口：{}（匿名：{}，仅公开：{}）\n- 凭据来源：`{}`\n- 本地扫描目录：{}\n- 结果状态：{}（未完成仓库 {} 个；仓库列表{}）\n- 范围：{} {} 个，筛选后 {} 个；已克隆远端 {} 个（副本共 {} 个，多副本远端 {} 个）；未克隆 {} 个（public {} / private {}）\n- 其他本地仓库（未匹配）：{} 个\n- 过滤：{}\n\n",
        report.version,
        report.owner,
        report.owner_type,
        api_label(report.api, report.anonymous),
        report.anonymous,
        report.public_only,
        report.token_source,
        report.roots.join("  "),
        if report.partial { "部分结果" } else { "完整" },
        report.incomplete_repos,
        if report.list_complete { "完整" } else { "未完整" },
        if report.public_only { "公开仓库" } else { "可访问仓库" },
        report.summary.remote_total,
        report.summary.scope_total,
        report.summary.cloned_remotes,
        report.summary.local_copies_total,
        report.summary.multi_copy_remotes,
        report.summary.missing_total,
        report.summary.missing_public,
        report.summary.missing_private,
        report.summary.other_local_repos,
        if report.filter.is_empty() { "无".to_string() } else { report.filter.join("  ") }
    ));
    if !report.unfinished_repos.is_empty() {
        out.push_str(&format!(
            "- 未完成仓库：{}\n",
            report.unfinished_repos.join("、")
        ));
    }
    if let Some(cache) = &report.cache {
        out.push_str(&format!(
            "- 匿名缓存：命中 {}，续查仓库 {} 个，仓库列表续查 {}，本次已保存 {}\n",
            cache.hit, cache.resumed_repos, cache.resumed_repo_list, cache.saved
        ));
    }
    out.push('\n');
    if !report.summary_only {
        out.push_str("## 未克隆仓库\n\n");
        if missing.is_empty() {
            out.push_str("（无）\n\n");
        } else {
            out.push_str("| 仓库 | 可见性 | 标记 | 默认分支 | 主语言 | 字节 | URL |\n| --- | --- | --- | --- | --- | --- | --- |\n");
            for m in missing {
                let mut flags: Vec<&str> = Vec::new();
                if m.repo.is_fork {
                    flags.push("fork");
                }
                if m.repo.is_archived {
                    flags.push("archived");
                }
                if m.repo.is_empty {
                    flags.push("empty");
                }
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} | {} | {} |\n",
                    md_cell(&m.repo.name_with_owner),
                    visibility_label(m.repo.is_private),
                    if flags.is_empty() {
                        "—".into()
                    } else {
                        flags.join(",")
                    },
                    md_cell(m.repo.default_branch.as_deref().unwrap_or("—")),
                    md_cell(m.repo.top_language.as_deref().unwrap_or("—")),
                    format_bytes(m.repo.total_bytes),
                    md_cell(&m.repo.url)
                ));
            }
            out.push('\n');
        }
        out.push_str("## 已克隆（保留多副本）\n\n");
        if cloned.is_empty() {
            out.push_str("（无）\n\n");
        } else {
            out.push_str("| 仓库 | 可见性 | 副本数 | 本地路径 |\n| --- | --- | --- | --- |\n");
            for c in cloned {
                out.push_str(&format!(
                    "| {} | {} | {} | {} |\n",
                    md_cell(&c.repo.name_with_owner),
                    visibility_label(c.repo.is_private),
                    c.copy_count,
                    md_cell(
                        &c.copies
                            .iter()
                            .map(|p| p.path.display().to_string())
                            .collect::<Vec<_>>()
                            .join("; ")
                    )
                ));
            }
            out.push('\n');
        }
        if !other_local.is_empty() {
            out.push_str("## 其他本地仓库（未匹配到该 owner 范围）\n\n| 路径 | 远端（脱敏） | 分支 |\n| --- | --- | --- |\n");
            for o in other_local {
                out.push_str(&format!(
                    "| {} | {} | {} |\n",
                    md_cell(&o.path.display().to_string()),
                    md_cell(o.remote.as_deref().unwrap_or("—")),
                    md_cell(o.branch.as_deref().unwrap_or("<detached>"))
                ));
            }
            out.push('\n');
        }
    }
    out.push_str("## 口径与限制\n\n");
    for l in &report.limitations {
        out.push_str(&format!("- {l}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_row_keeps_missing_and_cloned_status() {
        let repo = GitHubRepo {
            name_with_owner: "Sunrisies/demo".into(),
            name: "demo".into(),
            url: "https://github.com/Sunrisies/demo".into(),
            ssh_url: None,
            is_private: true,
            is_fork: false,
            is_archived: false,
            is_empty: false,
            disk_usage_kb: None,
            default_branch: Some("main".into()),
            default_branch_oid: Some("abc".into()),
            pushed_at: None,
            updated_at: None,
            total_bytes: 100,
            top_language: Some("Rust".into()),
            languages: vec![],
            languages_complete: true,
        };
        let row = remote_row("missing", &repo, "github.com/sunrisies/demo", 0, "");
        assert_eq!(row[0], "missing");
        assert_eq!(row[1], "Sunrisies/demo");
        assert_eq!(row[3], "private");
        assert_eq!(row[10], "0");
    }
}
