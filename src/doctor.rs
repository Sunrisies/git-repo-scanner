// doctor 命令：保守评估仓库数据丢失风险（纯只读，绝不自动清理）。

use crate::app::{write_json_file, write_text_file};
use crate::cli::{CommandKind, Options, OutputFormat};
use crate::compare::{CompareRepo, analyze_repo};
use crate::gitcmd;
use crate::model::{BranchStatus, RepoKind};
use crate::scan::{
    RepoDetails, discover_in_roots, read_repo_details, reset_skipped_dirs, skipped_dirs,
};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RiskLevel {
    Low,
    Medium,
    High,
    Unknown,
}

impl RiskLevel {
    fn label(self) -> &'static str {
        match self {
            RiskLevel::Low => "低",
            RiskLevel::Medium => "中",
            RiskLevel::High => "高",
            RiskLevel::Unknown => "未知",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct SubmoduleEntry {
    pub(crate) path: String,
    pub(crate) status: String,
    pub(crate) commit: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DoctorRepo {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) kind: &'static str,
    pub(crate) branch: Option<String>,
    pub(crate) head: Option<String>,
    pub(crate) remote: Option<String>,
    pub(crate) risk: RiskLevel,
    pub(crate) risk_reasons: Vec<String>,
    pub(crate) unknown_reasons: Vec<String>,
    pub(crate) staged: usize,
    pub(crate) unstaged: usize,
    pub(crate) untracked: usize,
    pub(crate) ignored: usize,
    pub(crate) stashes: Option<usize>,
    pub(crate) unique_commits: Option<usize>,
    pub(crate) local_only_branches: Option<Vec<String>>,
    pub(crate) submodules: Option<Vec<SubmoduleEntry>>,
    pub(crate) is_submodule: bool,
    pub(crate) shared_worktree: Option<bool>,
    pub(crate) worktree_count: Option<usize>,
    pub(crate) worktrees: Option<Vec<String>>,
    pub(crate) shallow: bool,
    pub(crate) detached: bool,
    pub(crate) relation: String,
    pub(crate) upstream_state: String,
    pub(crate) limitations: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct DoctorSummary {
    pub(crate) total: usize,
    pub(crate) low: usize,
    pub(crate) medium: usize,
    pub(crate) high: usize,
    pub(crate) unknown: usize,
    pub(crate) overall_risk: String,
    pub(crate) dirty_repos: usize,
    pub(crate) ignored_repos: usize,
    pub(crate) stashed_repos: usize,
    pub(crate) unique_commit_repos: usize,
    pub(crate) submodule_repos: usize,
    pub(crate) shared_worktree_repos: usize,
    pub(crate) shallow_repos: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct DoctorReport {
    pub(crate) command: &'static str,
    pub(crate) version: &'static str,
    pub(crate) read_only: bool,
    pub(crate) offline: bool,
    pub(crate) auto_cleanup: bool,
    pub(crate) roots: Vec<String>,
    pub(crate) skipped_dirs: usize,
    pub(crate) summary: DoctorSummary,
    pub(crate) limitations: Vec<String>,
    pub(crate) repos: Vec<DoctorRepo>,
}

struct StatusCounts {
    staged: usize,
    unstaged: usize,
    untracked: usize,
    ignored: usize,
}

fn probe_status(repo: &Path) -> Option<StatusCounts> {
    let out = gitcmd::output(
        repo,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored",
            "--untracked-files=all",
        ],
    )?;
    if !out.status.success() {
        return None;
    }
    let mut counts = StatusCounts {
        staged: 0,
        unstaged: 0,
        untracked: 0,
        ignored: 0,
    };
    let mut chunks = out.stdout.split(|b| *b == 0).filter(|c| !c.is_empty());
    while let Some(entry) = chunks.next() {
        if entry.len() < 3 {
            continue;
        }
        let x = entry[0] as char;
        let y = entry[1] as char;
        if x == '?' && y == '?' {
            counts.untracked += 1;
        } else if x == '!' && y == '!' {
            counts.ignored += 1;
        } else {
            if x != ' ' && x != '?' {
                counts.staged += 1;
            }
            if y != ' ' && y != '?' {
                counts.unstaged += 1;
            }
            if x == 'R' || x == 'C' {
                // -z 格式下重命名/复制条目后面紧跟原路径，跳过
                let _ = chunks.next();
            }
        }
    }
    Some(counts)
}

fn probe_stashes(repo: &Path, kind: RepoKind) -> Option<usize> {
    if kind == RepoKind::Bare {
        // 裸仓没有工作树；仅检查 refs/stash 是否存在，无法读取则按未知
        if gitcmd::success(repo, &["rev-parse", "--verify", "refs/stash"]) {
            return Some(1);
        }
        return Some(0);
    }
    gitcmd::lines(repo, &["stash", "list", "--format=%H"]).map(|v| v.len())
}

fn probe_submodules(details: &RepoDetails) -> Option<Vec<SubmoduleEntry>> {
    let info = &details.info;
    if info.status == BranchStatus::Invalid {
        return None;
    }
    if details.kind == RepoKind::Bare {
        let Some(head) = info.head.as_deref() else {
            return Some(Vec::new());
        };
        let has_gitmodules = gitcmd::stdout(
            &info.path,
            &["ls-tree", "-r", "--name-only", head, ".gitmodules"],
        )
        .map(|s| s.lines().any(|l| l.trim() == ".gitmodules"))
        .unwrap_or(false);
        if has_gitmodules {
            return None;
        }
        return Some(Vec::new());
    }
    let Some(root) = details.worktree_root.as_deref() else {
        return Some(Vec::new());
    };
    if !root.join(".gitmodules").is_file() {
        return Some(Vec::new());
    }
    let output = gitcmd::output(&info.path, &["submodule", "status", "--recursive"])?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut entries = Vec::new();
    for raw_line in text.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }
        let line = raw_line
            .strip_prefix(' ')
            .map(|s| (' ', s))
            .unwrap_or_else(|| {
                let mut chars = raw_line.chars();
                let c = chars.next().unwrap_or(' ');
                (c, chars.as_str())
            });
        let (flag, rest) = line;
        let mut parts = rest.split_whitespace();
        let commit = parts.next().map(str::to_string);
        let path = parts.next().unwrap_or("").to_string();
        if path.is_empty() {
            continue;
        }
        let status = match flag {
            ' ' => "clean",
            '-' => "uninitialized",
            '+' => "modified",
            'U' => "conflict",
            _ => "unknown",
        }
        .to_string();
        entries.push(SubmoduleEntry {
            path,
            status,
            commit,
        });
    }
    Some(entries)
}

fn probe_worktrees(repo: &Path) -> Option<Vec<String>> {
    let text = gitcmd::stdout(repo, &["worktree", "list", "--porcelain"])?;
    let mut paths = Vec::new();
    for line in text.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            paths.push(p.trim().to_string());
        }
    }
    Some(paths)
}

fn kind_str(kind: RepoKind) -> &'static str {
    match kind {
        RepoKind::Normal => "normal",
        RepoKind::Bare => "bare",
        RepoKind::Worktree => "worktree",
        RepoKind::Submodule => "submodule",
    }
}

/// 评估单个仓库的风险；`shared_common_with` 是扫描范围内与它共享 common git dir 的其他仓库路径。
pub(crate) fn assess_repo(details: &RepoDetails, shared_common_with: &[PathBuf]) -> DoctorRepo {
    let info = &details.info;
    let repo = &info.path;
    let invalid = info.status == BranchStatus::Invalid;
    let bare = details.kind == RepoKind::Bare;
    let mut unknown_reasons: Vec<String> = Vec::new();
    let mut high_reasons: Vec<String> = Vec::new();
    let mut medium_reasons: Vec<String> = Vec::new();
    let mut limitations: Vec<String> = Vec::new();

    if invalid {
        unknown_reasons.push("invalid_repo".into());
    }

    // 工作区状态：暂存 / 未暂存 / 未跟踪 / 忽略
    let (staged, unstaged, untracked, ignored) = if invalid {
        (0, 0, 0, 0)
    } else if bare {
        limitations.push("bare_no_worktree".into());
        (0, 0, 0, 0)
    } else {
        match probe_status(repo) {
            Some(c) => (c.staged, c.unstaged, c.untracked, c.ignored),
            None => {
                unknown_reasons.push("status_unavailable".into());
                (0, 0, 0, 0)
            }
        }
    };

    let compare: CompareRepo = analyze_repo(details);
    let unique_commits = compare.unpushed_count;
    if unique_commits.is_none() && !invalid {
        unknown_reasons.push("unique_commits_unknown".into());
    }
    let local_only_branches = compare.local_only_branches.clone();
    if local_only_branches.is_none() && !invalid {
        unknown_reasons.push("local_only_branches_unknown".into());
    }
    let stashes = if invalid {
        None
    } else {
        match probe_stashes(repo, details.kind) {
            Some(n) => Some(n),
            None => {
                unknown_reasons.push("stash_unavailable".into());
                None
            }
        }
    };
    let submodules = if invalid {
        None
    } else {
        match probe_submodules(details) {
            Some(s) => Some(s),
            None => {
                unknown_reasons.push("submodule_status_unknown".into());
                None
            }
        }
    };
    let worktrees = if invalid {
        None
    } else {
        match probe_worktrees(repo) {
            Some(w) => Some(w),
            None => {
                unknown_reasons.push("worktree_list_unavailable".into());
                None
            }
        }
    };
    let worktree_count = worktrees.as_ref().map(|v| v.len());
    let shared_worktree = if invalid {
        None
    } else {
        match (&worktrees, !shared_common_with.is_empty()) {
            (Some(w), cross) => Some(w.len() > 1 || cross),
            (None, true) => Some(true),
            (None, false) => None,
        }
    };
    if details.shallow {
        unknown_reasons.push("shallow_clone_history_incomplete".into());
    }

    if staged > 0 {
        high_reasons.push("staged_changes".into());
    }
    if unstaged > 0 {
        high_reasons.push("unstaged_changes".into());
    }
    if untracked > 0 {
        high_reasons.push("untracked_files".into());
    }
    if ignored > 0 {
        medium_reasons.push("ignored_files".into());
    }
    if stashes.unwrap_or(0) > 0 {
        high_reasons.push("stash_present".into());
    }
    if unique_commits.unwrap_or(0) > 0 {
        high_reasons.push("unique_commits".into());
    }
    if local_only_branches
        .as_ref()
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        medium_reasons.push("local_only_branches".into());
    }
    if submodules.as_ref().map(|v| !v.is_empty()).unwrap_or(false) {
        high_reasons.push("submodules_present".into());
    }
    if shared_worktree == Some(true) {
        high_reasons.push("shared_worktree".into());
    }
    if info.branch.is_none() && !invalid {
        medium_reasons.push("detached_head".into());
    }
    if matches!(
        compare.upstream.state.as_str(),
        "missing_config" | "missing_ref" | "stale" | "unknown"
    ) && !invalid
    {
        medium_reasons.push("upstream_missing_or_stale".into());
    }
    if bare {
        medium_reasons.push("bare_repo".into());
    }

    let risk = if !unknown_reasons.is_empty() {
        RiskLevel::Unknown
    } else if !high_reasons.is_empty() {
        RiskLevel::High
    } else if !medium_reasons.is_empty() {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    };
    let mut risk_reasons = high_reasons;
    risk_reasons.extend(medium_reasons);
    limitations.extend(compare.limitations.iter().cloned());

    DoctorRepo {
        path: info.path.clone(),
        name: info.name.clone(),
        kind: kind_str(info.kind),
        branch: info.branch.clone(),
        head: info.head.clone(),
        remote: info.remote.clone(),
        risk,
        risk_reasons,
        unknown_reasons,
        staged,
        unstaged,
        untracked,
        ignored,
        stashes,
        unique_commits,
        local_only_branches,
        submodules,
        is_submodule: info.kind == RepoKind::Submodule,
        shared_worktree,
        worktree_count,
        worktrees,
        shallow: details.shallow,
        detached: info.branch.is_none() && !invalid,
        relation: format!("{:?}", compare.relation).to_lowercase(),
        upstream_state: compare.upstream.state.clone(),
        limitations,
    }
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

    // 共享 common git dir 的仓库（worktree/共享存储）
    let mut by_common: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    for d in &details {
        let key = d
            .common_dir
            .canonicalize()
            .unwrap_or_else(|_| d.common_dir.clone());
        by_common.entry(key).or_default().push(d.info.path.clone());
    }
    let details_ref = &details;
    let mut repos: Vec<DoctorRepo> = details
        .par_iter()
        .map(|d| {
            let key = d
                .common_dir
                .canonicalize()
                .unwrap_or_else(|_| d.common_dir.clone());
            let others: Vec<PathBuf> = by_common
                .get(&key)
                .map(|v| v.iter().filter(|p| *p != &d.info.path).cloned().collect())
                .unwrap_or_default();
            let _ = details_ref;
            assess_repo(d, &others)
        })
        .collect();
    repos.sort_by(|a, b| a.path.cmp(&b.path));

    let mut summary = DoctorSummary {
        total: repos.len(),
        ..DoctorSummary::default()
    };
    for r in &repos {
        match r.risk {
            RiskLevel::Low => summary.low += 1,
            RiskLevel::Medium => summary.medium += 1,
            RiskLevel::High => summary.high += 1,
            RiskLevel::Unknown => summary.unknown += 1,
        }
        if r.staged + r.unstaged + r.untracked > 0 {
            summary.dirty_repos += 1;
        }
        if r.ignored > 0 {
            summary.ignored_repos += 1;
        }
        if r.stashes.unwrap_or(0) > 0 {
            summary.stashed_repos += 1;
        }
        if r.unique_commits.unwrap_or(0) > 0 {
            summary.unique_commit_repos += 1;
        }
        if r.submodules
            .as_ref()
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        {
            summary.submodule_repos += 1;
        }
        if r.shared_worktree == Some(true) {
            summary.shared_worktree_repos += 1;
        }
        if r.shallow {
            summary.shallow_repos += 1;
        }
    }
    summary.overall_risk = if summary.high > 0 {
        "high"
    } else if summary.unknown > 0 {
        "unknown"
    } else if summary.medium > 0 {
        "medium"
    } else {
        "low"
    }
    .to_string();

    let report = DoctorReport {
        command: CommandKind::Doctor.as_str(),
        version: env!("CARGO_PKG_VERSION"),
        read_only: true,
        offline: true,
        auto_cleanup: false,
        roots: opts.roots.clone(),
        skipped_dirs: skipped,
        summary,
        limitations: vec![
            "本命令只读评估，不修改、不清理、不删除任何文件；auto_cleanup 恒为 false。".into(),
            "证据不足（仓库损坏、git 探测失败、浅克隆等）一律标为 unknown，不猜测安全。".into(),
            "离线评估无法确认远端最新状态与未抓取对象；忽略文件可能包含本地重要数据，不能视为可丢弃。".into(),
            "共享 worktree/子模块/独有提交/stash/未提交改动均保守提高风险等级。".into(),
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

fn opt_num(v: Option<usize>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "?".into())
}

fn submodule_summary(v: &Option<Vec<SubmoduleEntry>>) -> String {
    match v {
        None => "?".into(),
        Some(entries) if entries.is_empty() => "—".into(),
        Some(entries) => {
            let bad = entries.iter().filter(|e| e.status != "clean").count();
            if bad == 0 {
                entries.len().to_string()
            } else {
                format!("{}({}异常)", entries.len(), bad)
            }
        }
    }
}

fn print_table(report: &DoctorReport) {
    println!("扫描目录：{}", report.roots.join("  "));
    if report.skipped_dirs > 0 {
        println!(
            "跳过 {} 个无法读取的目录（权限/IO 错误）",
            report.skipped_dirs
        );
    }
    println!(
        "找到 {} 个仓库（只读体检，绝不自动清理；整体风险：{}）",
        report.summary.total, report.summary.overall_risk
    );
    println!();
    let headers = [
        "仓库",
        "风险",
        "分支",
        "暂存",
        "未暂存",
        "未跟踪",
        "忽略",
        "Stash",
        "独有提交",
        "子模块",
        "共享WT",
        "原因/未知",
    ];
    let mut rows = Vec::new();
    for r in &report.repos {
        let mut notes: Vec<String> = Vec::new();
        notes.extend(r.risk_reasons.iter().cloned());
        for u in &r.unknown_reasons {
            notes.push(format!("未知:{u}"));
        }
        rows.push(vec![
            r.path.display().to_string(),
            r.risk.label().to_string(),
            r.branch.clone().unwrap_or_else(|| "<detached>".into()),
            r.staged.to_string(),
            r.unstaged.to_string(),
            r.untracked.to_string(),
            r.ignored.to_string(),
            opt_num(r.stashes),
            opt_num(r.unique_commits),
            submodule_summary(&r.submodules),
            match r.shared_worktree {
                Some(true) => format!("是({})", r.worktree_count.unwrap_or(0)),
                Some(false) => "否".into(),
                None => "?".into(),
            },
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
    println!(
        "{}",
        headers
            .iter()
            .zip(&widths)
            .map(|(h, w)| pad(h, *w))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
    );
    for row in &rows {
        println!(
            "{}",
            row.iter()
                .zip(&widths)
                .map(|(c, w)| pad(c, *w))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
        );
    }
    println!();
    println!(
        "汇总：低 {}  中 {}  高 {}  未知 {}；有改动 {}；有忽略文件 {}；有 stash {}；有独有提交 {}；含子模块 {}；共享 worktree {}；浅克隆 {}",
        report.summary.low,
        report.summary.medium,
        report.summary.high,
        report.summary.unknown,
        report.summary.dirty_repos,
        report.summary.ignored_repos,
        report.summary.stashed_repos,
        report.summary.unique_commit_repos,
        report.summary.submodule_repos,
        report.summary.shared_worktree_repos,
        report.summary.shallow_repos
    );
    println!("结论：只读评估，证据不足标未知；本工具不会自动清理，任何处理需人工确认后复扫验证。");
}

fn risk_code(risk: RiskLevel) -> &'static str {
    match risk {
        RiskLevel::Low => "low",
        RiskLevel::Medium => "medium",
        RiskLevel::High => "high",
        RiskLevel::Unknown => "unknown",
    }
}

fn render_markdown(report: &DoctorReport) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner doctor 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- 模式：只读体检（read_only={}，offline={}，auto_cleanup={}）\n- 扫描目录：{}\n- 跳过目录：{}\n- 整体风险：{}\n\n",
        report.version,
        report.read_only,
        report.offline,
        report.auto_cleanup,
        report.roots.join("  "),
        report.skipped_dirs,
        report.summary.overall_risk
    ));
    out.push_str("## 汇总\n\n");
    out.push_str(&format!(
        "- 低 {} / 中 {} / 高 {} / 未知 {}\n- 有改动 {}；有忽略文件 {}；有 stash {}；有独有提交 {}；含子模块 {}；共享 worktree {}；浅克隆 {}\n\n",
        report.summary.low,
        report.summary.medium,
        report.summary.high,
        report.summary.unknown,
        report.summary.dirty_repos,
        report.summary.ignored_repos,
        report.summary.stashed_repos,
        report.summary.unique_commit_repos,
        report.summary.submodule_repos,
        report.summary.shared_worktree_repos,
        report.summary.shallow_repos
    ));
    out.push_str("## 仓库明细\n\n");
    out.push_str("| 仓库 | 形态 | 分支 | 风险 | 暂存/未暂存/未跟踪/忽略 | Stash | 独有提交 | 独有分支 | 子模块 | 共享WT | 上游 | 原因 |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for r in &report.repos {
        let mut reasons = r.risk_reasons.clone();
        reasons.extend(r.unknown_reasons.iter().map(|u| format!("unknown:{u}")));
        out.push_str(&format!(
            "| {} | {} | {} | {}({}) | {}/{}/{}/{} | {} | {} | {} | {} | {} | {} | {} |\n",
            md_escape(&r.path.display().to_string()),
            r.kind,
            md_escape(r.branch.as_deref().unwrap_or("<detached>")),
            r.risk.label(),
            risk_code(r.risk),
            r.staged,
            r.unstaged,
            r.untracked,
            r.ignored,
            opt_num(r.stashes),
            opt_num(r.unique_commits),
            r.local_only_branches
                .as_ref()
                .map(|v| if v.is_empty() {
                    "—".into()
                } else {
                    v.join(",")
                })
                .unwrap_or_else(|| "?".into()),
            submodule_summary(&r.submodules),
            match r.shared_worktree {
                Some(true) => "是",
                Some(false) => "否",
                None => "?",
            },
            r.upstream_state,
            md_escape(&reasons.join(", "))
        ));
    }
    out.push_str("\n## 局限与安全声明\n\n");
    for l in &report.limitations {
        out.push_str(&format!("- {l}\n"));
    }
    out.push_str("\n> 所有 remote 地址中的凭据均已脱敏为 `***`；本工具不会执行任何清理操作。\n");
    out
}

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risk_labels() {
        assert_eq!(RiskLevel::Low.label(), "低");
        assert_eq!(RiskLevel::Medium.label(), "中");
        assert_eq!(RiskLevel::High.label(), "高");
        assert_eq!(RiskLevel::Unknown.label(), "未知");
        assert_eq!(risk_code(RiskLevel::Unknown), "unknown");
    }

    #[test]
    fn submodule_summary_formats() {
        assert_eq!(submodule_summary(&None), "?");
        assert_eq!(submodule_summary(&Some(vec![])), "—");
        let entries = vec![SubmoduleEntry {
            path: "sub".into(),
            status: "modified".into(),
            commit: None,
        }];
        assert_eq!(submodule_summary(&Some(entries)), "1(1异常)");
    }
}
