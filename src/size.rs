// size 命令：只读统计磁盘占用，去重共享 git 存储与硬链接，并保守估算可释放空间。

use crate::app::{write_json_file, write_text_file};
use crate::cli::{CommandKind, Options, OutputFormat};
use crate::doctor::{RiskLevel, assess_repo};
use crate::model::RepoKind;
use crate::remote::normalize_addr;
use crate::scan::{
    RepoDetails, discover_in_roots, read_repo_details, reset_skipped_dirs, skipped_dirs,
};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum FileId {
    #[cfg(unix)]
    Unix(u64, u64),
    #[cfg(not(unix))]
    Path(PathBuf),
}

#[cfg(unix)]
fn file_id(meta: &fs::Metadata, _path: &Path) -> FileId {
    use std::os::unix::fs::MetadataExt;
    FileId::Unix(meta.dev(), meta.ino())
}

#[cfg(unix)]
fn file_links(meta: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.nlink()
}

#[cfg(not(unix))]
fn file_id(_meta: &fs::Metadata, path: &Path) -> FileId {
    FileId::Path(path.to_path_buf())
}

#[cfg(not(unix))]
fn file_links(_meta: &fs::Metadata) -> u64 {
    1
}

struct FileEntry {
    size: u64,
    links: u64,
    owners: BTreeSet<usize>,
}

struct Collector {
    files: HashMap<FileId, FileEntry>,
    errors: usize,
    skipped_symlinks: usize,
}

impl Collector {
    fn new() -> Self {
        Self {
            files: HashMap::new(),
            errors: 0,
            skipped_symlinks: 0,
        }
    }

    fn add_file(
        &mut self,
        id: FileId,
        size: u64,
        links: u64,
        owners: &[usize],
        scope_ids: &mut HashSet<FileId>,
    ) {
        let entry = self.files.entry(id.clone()).or_insert_with(|| FileEntry {
            size,
            links,
            owners: BTreeSet::new(),
        });
        for &owner in owners {
            entry.owners.insert(owner);
        }
        scope_ids.insert(id);
    }

    fn walk_scope(
        &mut self,
        root: &Path,
        owners: &[usize],
        skip_dot_git: bool,
        skip_repo_roots: &HashSet<PathBuf>,
        current_repo_root: Option<&Path>,
        scope_ids: &mut HashSet<FileId>,
    ) {
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => {
                    self.errors += 1;
                    continue;
                }
            };
            for res in entries {
                let entry = match res {
                    Ok(e) => e,
                    Err(_) => {
                        self.errors += 1;
                        continue;
                    }
                };
                let path = entry.path();
                let meta = match fs::symlink_metadata(&path) {
                    Ok(m) => m,
                    Err(_) => {
                        self.errors += 1;
                        continue;
                    }
                };
                let ft = meta.file_type();
                if ft.is_symlink() {
                    // 不跟随符号链接；仅把符号链接自身计入（很小），不访问目标
                    self.skipped_symlinks += 1;
                    let id = file_id(&meta, &path);
                    self.add_file(id, meta.len(), file_links(&meta), owners, scope_ids);
                    continue;
                }
                if ft.is_dir() {
                    if skip_dot_git && entry.file_name() == ".git" {
                        continue;
                    }
                    // 嵌套仓库由它自己的 scope 统计，父仓库工作树跳过该目录
                    if let Some(cur) = current_repo_root {
                        if path != cur && skip_repo_roots.contains(&path) {
                            continue;
                        }
                    }
                    stack.push(path);
                } else if ft.is_file() {
                    let id = file_id(&meta, &path);
                    self.add_file(id, meta.len(), file_links(&meta), owners, scope_ids);
                }
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct SizeRepo {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) kind: &'static str,
    pub(crate) branch: Option<String>,
    pub(crate) remote: Option<String>,
    pub(crate) referenced_bytes: u64,
    pub(crate) worktree_bytes: u64,
    pub(crate) git_bytes: u64,
    pub(crate) unique_bytes: u64,
    pub(crate) shared_bytes: u64,
    pub(crate) hardlinked_files: usize,
    pub(crate) shared_git_with: Vec<PathBuf>,
    pub(crate) doctor_risk: RiskLevel,
}

#[derive(Debug, Serialize)]
pub(crate) struct ReclaimCandidate {
    pub(crate) path: PathBuf,
    pub(crate) source_key: String,
    pub(crate) unique_bytes: u64,
    pub(crate) reason: &'static str,
}

#[derive(Debug, Serialize)]
pub(crate) struct SharedGitStorage {
    pub(crate) path: PathBuf,
    pub(crate) repos: Vec<PathBuf>,
    pub(crate) referenced_bytes: u64,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct SizeSummary {
    pub(crate) total_physical_bytes: u64,
    pub(crate) naive_total_bytes: u64,
    pub(crate) deduped_bytes: u64,
    pub(crate) reclaimable_bytes: u64,
    pub(crate) repo_count: usize,
    pub(crate) invalid_repos: usize,
    pub(crate) complete: bool,
    pub(crate) walk_errors: usize,
    pub(crate) hardlinked_files: usize,
    pub(crate) shared_git_storage_groups: usize,
    pub(crate) skipped_symlinks: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct SizeReport {
    pub(crate) command: &'static str,
    pub(crate) version: &'static str,
    pub(crate) read_only: bool,
    pub(crate) offline: bool,
    pub(crate) roots: Vec<String>,
    pub(crate) skipped_dirs: usize,
    pub(crate) summary: SizeSummary,
    pub(crate) limitations: Vec<String>,
    pub(crate) shared_git_storages: Vec<SharedGitStorage>,
    pub(crate) reclaimable_candidates: Vec<ReclaimCandidate>,
    pub(crate) repos: Vec<SizeRepo>,
}

pub(crate) fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.2} {} ({n} B)", UNITS[unit])
}

fn kind_str(kind: RepoKind) -> &'static str {
    match kind {
        RepoKind::Normal => "normal",
        RepoKind::Bare => "bare",
        RepoKind::Worktree => "worktree",
        RepoKind::Submodule => "submodule",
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

    let valid_indices: Vec<usize> = details
        .iter()
        .enumerate()
        .filter(|(_, d)| d.info.status != crate::model::BranchStatus::Invalid)
        .map(|(i, _)| i)
        .collect();
    let all_repo_roots: HashSet<PathBuf> = details.iter().map(|d| d.info.path.clone()).collect();

    // 按 common git dir 分组（worktree 共享 common dir）
    let mut common_map: BTreeMap<PathBuf, (PathBuf, Vec<usize>)> = BTreeMap::new();
    for &idx in &valid_indices {
        let d = &details[idx];
        let key = d
            .common_dir
            .canonicalize()
            .unwrap_or_else(|_| d.common_dir.clone());
        common_map
            .entry(key)
            .or_insert_with(|| (d.common_dir.clone(), Vec::new()))
            .1
            .push(idx);
    }

    let mut collector = Collector::new();
    let mut worktree_ids: Vec<HashSet<FileId>> = vec![HashSet::new(); details.len()];
    let mut git_ids: Vec<HashSet<FileId>> = vec![HashSet::new(); details.len()];
    let mut shared_git_infos: Vec<(PathBuf, Vec<usize>, HashSet<FileId>)> = Vec::new();

    // 工作树 scope：跳过 .git 与嵌套仓库根目录
    for &idx in &valid_indices {
        let d = &details[idx];
        if d.kind == RepoKind::Bare {
            continue;
        }
        if let Some(root) = d.worktree_root.as_deref() {
            let mut ids = HashSet::new();
            collector.walk_scope(
                root,
                &[idx],
                true,
                &all_repo_roots,
                Some(&d.info.path),
                &mut ids,
            );
            worktree_ids[idx] = ids;
        }
    }

    // git 存储 scope：同一 common_dir 只遍历一次，所有者记为该组所有仓库
    for (display_common, idxs) in common_map.values() {
        let mut ids = HashSet::new();
        collector.walk_scope(display_common, idxs, false, &HashSet::new(), None, &mut ids);
        for &idx in idxs {
            git_ids[idx].extend(ids.iter().cloned());
        }
        if idxs.len() > 1 {
            shared_git_infos.push((display_common.clone(), idxs.clone(), ids));
        }
    }

    let shared_common_members: HashMap<PathBuf, Vec<PathBuf>> = common_map
        .iter()
        .map(|(key, (_display, idxs))| {
            (
                key.clone(),
                idxs.iter().map(|&i| details[i].info.path.clone()).collect(),
            )
        })
        .collect();

    // 风险评估（复用 doctor；共享 common dir 时告知 assess_repo）
    let risks: Vec<Option<crate::doctor::DoctorRepo>> = valid_indices
        .par_iter()
        .map(|&idx| {
            let d = &details[idx];
            let key = d
                .common_dir
                .canonicalize()
                .unwrap_or_else(|_| d.common_dir.clone());
            let others: Vec<PathBuf> = shared_common_members
                .get(&key)
                .map(|v| v.iter().filter(|p| *p != &d.info.path).cloned().collect())
                .unwrap_or_default();
            Some(assess_repo(d, &others))
        })
        .collect();
    let mut risk_by_idx: HashMap<usize, RiskLevel> = HashMap::new();
    for (pos, &idx) in valid_indices.iter().enumerate() {
        if let Some(dr) = &risks[pos] {
            risk_by_idx.insert(idx, dr.risk);
        }
    }

    // 汇总每个文件的物理大小（去重硬链接/共享文件按 inode 只算一次）
    let total_physical_bytes: u64 = collector.files.values().map(|e| e.size).sum();

    let mut repos: Vec<SizeRepo> = Vec::new();
    let mut unique_by_idx: HashMap<usize, u64> = HashMap::new();
    let mut naive_total_bytes: u64 = 0;
    let mut hardlinked_file_total: usize = 0;
    for &idx in &valid_indices {
        let d = &details[idx];
        let mut union_ids: HashSet<FileId> = worktree_ids[idx].clone();
        union_ids.extend(git_ids[idx].iter().cloned());
        let worktree_bytes: u64 = worktree_ids[idx]
            .iter()
            .filter_map(|id| collector.files.get(id))
            .map(|e| e.size)
            .sum();
        let git_bytes: u64 = git_ids[idx]
            .iter()
            .filter_map(|id| collector.files.get(id))
            .map(|e| e.size)
            .sum();
        let referenced_bytes: u64 = union_ids
            .iter()
            .filter_map(|id| collector.files.get(id))
            .map(|e| e.size)
            .sum();
        let shared_bytes: u64 = union_ids
            .iter()
            .filter_map(|id| collector.files.get(id))
            .filter(|e| e.owners.len() > 1 || e.links > 1)
            .map(|e| e.size)
            .sum();
        let unique_bytes = referenced_bytes.saturating_sub(shared_bytes);
        let hardlinked_files = union_ids
            .iter()
            .filter_map(|id| collector.files.get(id))
            .filter(|e| e.links > 1)
            .count();
        hardlinked_file_total += hardlinked_files;
        naive_total_bytes += referenced_bytes;
        unique_by_idx.insert(idx, unique_bytes);

        let key = d
            .common_dir
            .canonicalize()
            .unwrap_or_else(|_| d.common_dir.clone());
        let shared_git_with: Vec<PathBuf> = shared_common_members
            .get(&key)
            .map(|v| v.iter().filter(|p| *p != &d.info.path).cloned().collect())
            .unwrap_or_default();

        repos.push(SizeRepo {
            path: d.info.path.clone(),
            name: d.info.name.clone(),
            kind: kind_str(d.info.kind),
            branch: d.info.branch.clone(),
            remote: d.info.remote.clone(),
            referenced_bytes,
            worktree_bytes,
            git_bytes,
            unique_bytes,
            shared_bytes,
            hardlinked_files,
            shared_git_with,
            doctor_risk: *risk_by_idx.get(&idx).unwrap_or(&RiskLevel::Unknown),
        });
    }
    repos.sort_by(|a, b| a.path.cmp(&b.path));

    let mut shared_git_storages: Vec<SharedGitStorage> = shared_git_infos
        .into_iter()
        .map(|(path, idxs, ids)| {
            let referenced_bytes: u64 = ids
                .iter()
                .filter_map(|id| collector.files.get(id))
                .map(|e| e.size)
                .sum();
            SharedGitStorage {
                path,
                repos: idxs.iter().map(|&i| details[i].info.path.clone()).collect(),
                referenced_bytes,
            }
        })
        .collect();
    shared_git_storages.sort_by(|a, b| a.path.cmp(&b.path));

    // 可释放估算：同源组内至少 2 个低风险副本时，保留一个，估算其余低风险副本的独占空间
    let mut source_groups: HashMap<String, Vec<usize>> = HashMap::new();
    for &idx in &valid_indices {
        if let Some(remote) = &details[idx].info.remote {
            let key = normalize_addr(remote);
            if !key.is_empty() {
                source_groups.entry(key).or_default().push(idx);
            }
        }
    }
    let mut group_keys: Vec<&String> = source_groups.keys().collect();
    group_keys.sort();
    let mut reclaimable_bytes: u64 = 0;
    let mut reclaimable_candidates: Vec<ReclaimCandidate> = Vec::new();
    for key in group_keys {
        let idxs = &source_groups[key];
        if idxs.len() < 2 {
            continue;
        }
        let mut low: Vec<(PathBuf, usize)> = idxs
            .iter()
            .filter(|&&i| risk_by_idx.get(&i) == Some(&RiskLevel::Low))
            .map(|&i| (details[i].info.path.clone(), i))
            .collect();
        if low.len() < 2 {
            continue;
        }
        low.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, idx) in low.iter().skip(1) {
            let bytes = *unique_by_idx.get(idx).unwrap_or(&0);
            if bytes == 0 {
                continue;
            }
            reclaimable_bytes = reclaimable_bytes.saturating_add(bytes);
            reclaimable_candidates.push(ReclaimCandidate {
                path: details[*idx].info.path.clone(),
                source_key: key.clone(),
                unique_bytes: bytes,
                reason: "duplicate_same_source_low_risk",
            });
        }
    }
    reclaimable_candidates.sort_by(|a, b| a.path.cmp(&b.path));

    let invalid_repos = details.len() - valid_indices.len();
    let complete = skipped == 0 && collector.errors == 0 && invalid_repos == 0;
    let deduped_bytes = naive_total_bytes.saturating_sub(total_physical_bytes);
    let summary = SizeSummary {
        total_physical_bytes,
        naive_total_bytes,
        deduped_bytes,
        reclaimable_bytes,
        repo_count: repos.len(),
        invalid_repos,
        complete,
        walk_errors: collector.errors,
        hardlinked_files: hardlinked_file_total,
        shared_git_storage_groups: shared_git_storages.len(),
        skipped_symlinks: collector.skipped_symlinks,
    };
    let mut limitations = vec![
        "只读统计文件大小（不含目录元数据），不跟随符号链接；权限/IO 错误会导致统计不完整（complete=false）。".into(),
        "total_physical_bytes 按文件身份（Unix dev+inode）全局去重，共享 git 存储与硬链接只计一次；naive_total 为各仓库引用之和。".into(),
        "reclaimable_bytes 仅估算同源组内至少 2 个 doctor 低风险副本时、保留一个后其余低风险副本的 unique_bytes（不含共享/硬链接字节），是保守下限，绝不自动删除。".into(),
        "默认离线，不 fetch；无法判断远端服务器状态。".into(),
    ];
    if cfg!(not(unix)) {
        limitations.push("当前平台无法按 inode 去重硬链接，硬链接可能被重复计入。".into());
    }
    if !complete {
        limitations
            .push("存在权限/IO 错误、跳过目录或无法读取的仓库，统计与可释放估算可能偏低。".into());
    }

    let report = SizeReport {
        command: CommandKind::Size.as_str(),
        version: env!("CARGO_PKG_VERSION"),
        read_only: true,
        offline: true,
        roots: opts.roots.clone(),
        skipped_dirs: skipped,
        summary,
        limitations,
        shared_git_storages,
        reclaimable_candidates,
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

fn print_table(report: &SizeReport) {
    println!("扫描目录：{}", report.roots.join("  "));
    if report.skipped_dirs > 0 {
        println!(
            "跳过 {} 个无法读取的目录（权限/IO 错误）",
            report.skipped_dirs
        );
    }
    println!(
        "找到 {} 个仓库（只读，不自动清理；统计{}）",
        report.summary.repo_count,
        if report.summary.complete {
            "完整"
        } else {
            "不完整"
        }
    );
    println!();
    let headers = [
        "仓库",
        "形态",
        "引用总计",
        "独占",
        "共享",
        "硬链接文件",
        "体检风险",
    ];
    let mut rows = Vec::new();
    for r in &report.repos {
        rows.push(vec![
            r.path.display().to_string(),
            r.kind.to_string(),
            format_bytes(r.referenced_bytes),
            format_bytes(r.unique_bytes),
            format_bytes(r.shared_bytes),
            r.hardlinked_files.to_string(),
            match r.doctor_risk {
                RiskLevel::Low => "低",
                RiskLevel::Medium => "中",
                RiskLevel::High => "高",
                RiskLevel::Unknown => "未知",
            }
            .to_string(),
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
        "物理总计（去重共享/硬链接）：{}；朴素合计：{}；去重节省：{}",
        format_bytes(report.summary.total_physical_bytes),
        format_bytes(report.summary.naive_total_bytes),
        format_bytes(report.summary.deduped_bytes)
    );
    println!(
        "可释放估算（保守）：{}（{} 个低风险同源重复副本）",
        format_bytes(report.summary.reclaimable_bytes),
        report.reclaimable_candidates.len()
    );
    for c in &report.reclaimable_candidates {
        println!(
            "  - {}  可释放约 {}（{}）",
            c.path.display(),
            format_bytes(c.unique_bytes),
            c.reason
        );
    }
    println!(
        "共享 git 存储组：{}；硬链接文件计数：{}；跳过符号链接：{}；遍历错误：{}",
        report.summary.shared_git_storage_groups,
        report.summary.hardlinked_files,
        report.summary.skipped_symlinks,
        report.summary.walk_errors
    );
    println!("注意：仅估算与展示，本工具不会删除任何文件；释放空间需人工确认后复扫验证。");
}

fn render_markdown(report: &SizeReport) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner size 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- 模式：只读磁盘统计\n- 扫描目录：{}\n- 跳过目录：{}\n- 统计完整：{}\n\n",
        report.version,
        report.roots.join("  "),
        report.skipped_dirs,
        report.summary.complete
    ));
    out.push_str("## 汇总\n\n");
    out.push_str(&format!(
        "- 物理总计（去重）：{}（{} 字节）\n- 朴素合计：{}（{} 字节）\n- 去重节省：{}（{} 字节）\n- 保守可释放估算：{}（{} 字节）\n- 仓库数：{}；共享 git 存储组：{}；硬链接文件：{}；遍历错误：{}\n\n",
        format_bytes(report.summary.total_physical_bytes),
        report.summary.total_physical_bytes,
        format_bytes(report.summary.naive_total_bytes),
        report.summary.naive_total_bytes,
        format_bytes(report.summary.deduped_bytes),
        report.summary.deduped_bytes,
        format_bytes(report.summary.reclaimable_bytes),
        report.summary.reclaimable_bytes,
        report.summary.repo_count,
        report.summary.shared_git_storage_groups,
        report.summary.hardlinked_files,
        report.summary.walk_errors
    ));
    out.push_str("## 仓库占用\n\n");
    out.push_str("| 仓库 | 形态 | 引用总计 | 工作树 | git 存储 | 独占 | 共享 | 硬链接文件 | 体检风险 | 共享 git 仓库 |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for r in &report.repos {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {:?} | {} |\n",
            md_escape(&r.path.display().to_string()),
            r.kind,
            r.referenced_bytes,
            r.worktree_bytes,
            r.git_bytes,
            r.unique_bytes,
            r.shared_bytes,
            r.hardlinked_files,
            r.doctor_risk,
            r.shared_git_with
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    out.push_str("\n## 可释放估算候选（保守）\n\n");
    if report.reclaimable_candidates.is_empty() {
        out.push_str("- 无：没有满足“同源组内至少 2 个低风险副本”的候选。\n");
    } else {
        for c in &report.reclaimable_candidates {
            out.push_str(&format!(
                "- {}：约 {} 字节（{}，来源 {}）\n",
                c.path.display(),
                c.unique_bytes,
                c.reason,
                c.source_key
            ));
        }
    }
    out.push_str("\n## 共享 git 存储\n\n");
    if report.shared_git_storages.is_empty() {
        out.push_str("- 无共享 common git dir 分组。\n");
    } else {
        for s in &report.shared_git_storages {
            out.push_str(&format!(
                "- {}：{} 字节，仓库：{}\n",
                s.path.display(),
                s.referenced_bytes,
                s.repos
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    out.push_str("\n## 局限说明\n\n");
    for l in &report.limitations {
        out.push_str(&format!("- {l}\n"));
    }
    out.push_str("\n> 所有 remote 地址中的凭据均已脱敏为 `***`；本工具不会执行任何删除操作。\n");
    out
}

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_formatting() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert!(format_bytes(1024).contains("1.00 KiB"));
        assert!(format_bytes(1024 * 1024).contains("1.00 MiB"));
    }
}
