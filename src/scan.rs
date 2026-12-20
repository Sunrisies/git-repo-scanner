// 扫描与仓库元信息解析：优先纯文件读取 .git，必要时才调用 git。

use crate::model::{BranchStatus, RepoInfo, RepoKind};
use crate::remote::{repo_name_from_remote, sanitize_remote_url};
use rayon::prelude::*;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 递归扫描时因权限/IO 错误跳过的目录数（每次运行开始清零）
static SKIPPED_DIRS: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn reset_skipped_dirs() {
    SKIPPED_DIRS.store(0, Ordering::Relaxed);
}

pub(crate) fn skipped_dirs() -> usize {
    SKIPPED_DIRS.load(Ordering::Relaxed)
}

fn skip_dir() {
    SKIPPED_DIRS.fetch_add(1, Ordering::Relaxed);
}

/// 单个仓库的完整解析结果（含 git 目录与对象存储信息，供 compare/doctor/size 复用）。
#[derive(Debug, Clone)]
pub(crate) struct RepoDetails {
    pub(crate) info: RepoInfo,
    pub(crate) kind: RepoKind,
    pub(crate) git_dir: PathBuf,
    pub(crate) common_dir: PathBuf,
    pub(crate) worktree_root: Option<PathBuf>,
    pub(crate) shallow: bool,
    pub(crate) object_dir: PathBuf,
    pub(crate) alternates: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub(crate) struct UpstreamConfig {
    pub(crate) remote: String,
    pub(crate) merge: String,
    pub(crate) tracking_ref: String,
}

/// 递归发现目录下的 Git 仓库：
/// - 普通仓库（含 `.git` 目录）
/// - 裸仓（目录本身含 HEAD/objects/refs 且 core.bare=true）
/// - worktree / 子模块（`.git` 文件指向 gitdir）
/// - 嵌套仓库：发现父仓库后仍继续进入工作树子目录（跳过 `.git`、不跟随符号链接）
/// - 不进入裸仓内部 objects/refs；权限/IO 错误只计数不中断；符号链接一律不跟随。
pub(crate) fn discover_repos(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    visit_dir(root, &mut out);
    out
}

fn visit_dir(dir: &Path, out: &mut Vec<PathBuf>) {
    let dot_git = dir.join(".git");
    let dot_git_type = fs::symlink_metadata(&dot_git).map(|m| m.file_type()).ok();
    let has_git = dot_git_type
        .map(|ft| ft.is_dir() || ft.is_file())
        .unwrap_or(false);
    let bare = !has_git && is_bare_repo_dir(dir);
    if has_git || bare {
        out.push(dir.to_path_buf());
    }
    if bare {
        return; // 裸仓内部不是工作树，不再递归
    }

    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => {
            skip_dir();
            return;
        }
    };
    let mut subdirs = Vec::new();
    for res in entries {
        let entry = match res {
            Ok(e) => e,
            Err(_) => {
                skip_dir();
                continue;
            }
        };
        let ft = match entry.file_type() {
            Ok(f) => f,
            Err(_) => {
                skip_dir();
                continue;
            }
        };
        if ft.is_symlink() {
            continue; // 不跟随符号链接，避免循环与越界
        }
        if ft.is_dir() {
            if entry.file_name() == ".git" {
                continue;
            }
            subdirs.push(entry.path());
        }
    }

    if subdirs.is_empty() {
        return;
    }
    let results: Vec<Vec<PathBuf>> = subdirs
        .par_iter()
        .map(|sub| {
            let mut v = Vec::new();
            visit_dir(sub, &mut v);
            v
        })
        .collect();
    for r in results {
        out.extend(r);
    }
}

/// 多根目录并行扫描并合并仓库路径。
pub(crate) fn discover_in_roots(roots: &[String]) -> Vec<PathBuf> {
    let per_root: Vec<Vec<PathBuf>> = roots
        .par_iter()
        .map(|r| discover_repos(Path::new(r)))
        .collect();
    let mut repos = Vec::new();
    for r in per_root {
        repos.extend(r);
    }
    repos
}

/// 判断目录本身是否是一个裸仓（HEAD + objects + refs + config 中 core.bare=true）。
pub(crate) fn is_bare_repo_dir(dir: &Path) -> bool {
    if !dir.join("HEAD").is_file() || !dir.join("objects").is_dir() || !dir.join("refs").is_dir() {
        return false;
    }
    match fs::read_to_string(dir.join("config")) {
        Ok(cfg) => config_is_bare(&cfg),
        Err(_) => false,
    }
}

fn config_is_bare(config: &str) -> bool {
    let mut in_core = false;
    for line in config.lines() {
        let line = line.trim();
        if let Some(inner) = line.strip_prefix('[') {
            if let Some(name) = inner.strip_suffix(']') {
                in_core = name.trim().eq_ignore_ascii_case("core");
            } else {
                in_core = false;
            }
            continue;
        }
        if in_core {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim().eq_ignore_ascii_case("bare") {
                    return v.trim().eq_ignore_ascii_case("true");
                }
            }
        }
    }
    false
}

/// 解析 .git 文件内容（gitdir: ...）为实际 git 目录。
fn parse_gitdir_file(repo: &Path) -> Option<PathBuf> {
    let s = fs::read_to_string(repo.join(".git")).ok()?;
    let p = s.strip_prefix("gitdir:")?.trim();
    if p.is_empty() {
        return None;
    }
    let pb = PathBuf::from(p);
    let resolved = if pb.is_absolute() { pb } else { repo.join(pb) };
    Some(resolved.canonicalize().unwrap_or(resolved))
}

struct RepoPaths {
    git_dir: PathBuf,
    common_dir: PathBuf,
    kind: RepoKind,
    worktree_root: Option<PathBuf>,
}

fn resolve_repo_paths(dir: &Path) -> Option<RepoPaths> {
    let dot_git = dir.join(".git");
    let meta = fs::symlink_metadata(&dot_git).ok();
    match meta {
        Some(m) if m.file_type().is_symlink() => None, // 不信任 .git 符号链接
        Some(m) if m.file_type().is_dir() => {
            let git_dir = dot_git;
            let common_dir = common_git_dir(&git_dir);
            Some(RepoPaths {
                git_dir,
                common_dir,
                kind: RepoKind::Normal,
                worktree_root: Some(dir.to_path_buf()),
            })
        }
        Some(m) if m.file_type().is_file() => {
            let git_dir = parse_gitdir_file(dir)?;
            let kind = if git_dir.join("commondir").is_file() {
                RepoKind::Worktree
            } else {
                RepoKind::Submodule
            };
            let common_dir = common_git_dir(&git_dir);
            Some(RepoPaths {
                git_dir,
                common_dir,
                kind,
                worktree_root: Some(dir.to_path_buf()),
            })
        }
        _ => {
            if is_bare_repo_dir(dir) {
                Some(RepoPaths {
                    git_dir: dir.to_path_buf(),
                    common_dir: dir.to_path_buf(),
                    kind: RepoKind::Bare,
                    worktree_root: None,
                })
            } else {
                None
            }
        }
    }
}

/// worktree 的 gitdir 里有 commondir 文件指向共享的 main .git 目录；
/// 普通仓库直接返回自身。
fn common_git_dir(git_dir: &Path) -> PathBuf {
    if let Ok(s) = fs::read_to_string(git_dir.join("commondir")) {
        let s = s.trim();
        if !s.is_empty() {
            let p = PathBuf::from(s);
            let resolved = if p.is_absolute() { p } else { git_dir.join(p) };
            return resolved.canonicalize().unwrap_or(resolved);
        }
    }
    git_dir.to_path_buf()
}

fn is_commit_hash(s: &str) -> bool {
    let len = s.len();
    (len == 40 || len == 64) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// 判断 .git/HEAD 是否是一个合法的 git HEAD：
/// - "ref: xxx"（符号引用，通常是分支）→ 合法
/// - commit hash（真正的 detached HEAD）→ 合法
/// - 文件缺失 / 内容为空 / 其它乱七八糟的内容 → 非法（空 .git / 损坏仓库）
fn head_is_valid(git_dir: &Path) -> bool {
    let head = match fs::read_to_string(git_dir.join("HEAD")) {
        Ok(h) => h.trim().to_string(),
        Err(_) => return false,
    };
    head.starts_with("ref: ") || is_commit_hash(&head)
}

/// 从 .git/HEAD 读当前分支名（纯文件，0 次 git 启动）。
fn branch_from_head(git_dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    head.strip_prefix("ref: refs/heads/")
        .map(|s| s.trim().to_string())
}

/// 解析 HEAD 指向的 commit（分支或 detached 均可，纯文件）。
fn resolve_head(git_dir: &Path, common_dir: &Path, branch: &Option<String>) -> Option<String> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if is_commit_hash(head) {
        return Some(head.to_ascii_lowercase());
    }
    if let Some(ref_name) = head.strip_prefix("ref: ") {
        return read_ref_commit(git_dir, common_dir, ref_name.trim());
    }
    branch
        .as_ref()
        .and_then(|b| read_ref_commit(git_dir, common_dir, &format!("refs/heads/{b}")))
}

fn remote_urls_from_config(git_dir: &Path) -> Vec<(String, String)> {
    let Ok(config) = fs::read_to_string(git_dir.join("config")) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String)> = Vec::new();
    let mut current_remote: Option<String> = None;
    for line in config.lines() {
        let line = line.trim();
        if let Some(inner) = line.strip_prefix("[remote ") {
            current_remote = inner
                .strip_suffix(']')
                .map(|s| s.trim().trim_matches('"').to_string());
            continue;
        }
        if line.starts_with('[') {
            current_remote = None;
            continue;
        }
        if let Some(remote) = &current_remote {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "url" {
                    let url = v.trim().to_string();
                    if !out.iter().any(|(name, _)| name == remote) {
                        out.push((remote.clone(), url));
                    }
                }
            }
        }
    }
    out
}

/// 从 .git/config 读 fetch URL（优先 origin，否则第一个 remote）。
pub(crate) fn remote_url_from_config(git_dir: &Path) -> Option<String> {
    let remotes = remote_urls_from_config(git_dir);
    remotes
        .iter()
        .find(|(name, _)| name == "origin")
        .map(|(_, url)| url.clone())
        .or_else(|| remotes.first().map(|(_, url)| url.clone()))
}

/// 按 remote 名读取配置中的 URL。
pub(crate) fn remote_url_for(git_dir: &Path, remote: &str) -> Option<String> {
    remote_urls_from_config(git_dir)
        .into_iter()
        .find(|(name, _)| name == remote)
        .map(|(_, url)| url)
}

/// 从 .git/config 的 [branch "<name>"] 段读真实 upstream 配置（remote + merge + tracking ref）。
pub(crate) fn upstream_config(git_dir: &Path, branch: &str) -> Option<UpstreamConfig> {
    let config = fs::read_to_string(git_dir.join("config")).ok()?;
    let mut in_target = false;
    let mut remote: Option<String> = None;
    let mut merge: Option<String> = None;

    for line in config.lines() {
        let line = line.trim();
        if let Some(inner) = line.strip_prefix("[branch ") {
            let name = inner
                .strip_suffix(']')
                .map(|s| s.trim().trim_matches('"').to_string());
            in_target = name.as_deref() == Some(branch);
            continue;
        }
        if line.starts_with('[') {
            in_target = false;
            continue;
        }
        if in_target {
            if let Some((k, v)) = line.split_once('=') {
                let v = v.trim();
                match k.trim() {
                    "remote" => remote = Some(v.to_string()),
                    "merge" => merge = Some(v.to_string()),
                    _ => {}
                }
            }
        }
    }

    let remote = remote?;
    let merge = merge?;
    let merge_branch = merge.strip_prefix("refs/heads/").unwrap_or(&merge);
    let tracking_ref = format!("refs/remotes/{remote}/{merge_branch}");
    Some(UpstreamConfig {
        remote,
        merge,
        tracking_ref,
    })
}

fn upstream_ref_from_config(git_dir: &Path, branch: &str) -> Option<String> {
    upstream_config(git_dir, branch).map(|c| c.tracking_ref)
}

fn read_ref_file(base: &Path, ref_name: &str) -> Option<String> {
    let path = base.join(ref_name);
    if let Ok(s) = fs::read_to_string(&path) {
        let s = s.trim();
        if is_commit_hash(s) {
            return Some(s.to_ascii_lowercase());
        }
    }
    None
}

fn packed_ref_commit(base: &Path, ref_name: &str) -> Option<String> {
    let packed = fs::read_to_string(base.join("packed-refs")).ok()?;
    for line in packed.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        if let Some((sha, name)) = line.split_once(' ') {
            if name.trim() == ref_name && is_commit_hash(sha) {
                return Some(sha.to_ascii_lowercase());
            }
        }
    }
    None
}

/// 纯文件读一个 ref 的 commit（.git/<ref_name>，或查 packed-refs）。
pub(crate) fn read_ref_commit(git_dir: &Path, common_dir: &Path, ref_name: &str) -> Option<String> {
    read_ref_file(git_dir, ref_name)
        .or_else(|| {
            if git_dir != common_dir {
                read_ref_file(common_dir, ref_name)
            } else {
                None
            }
        })
        .or_else(|| packed_ref_commit(common_dir, ref_name))
        .or_else(|| {
            if git_dir != common_dir {
                packed_ref_commit(git_dir, ref_name)
            } else {
                None
            }
        })
}

/// 纯文件判断一个 ref 是否本地存在（loose 文件，或 packed-refs 里有一行）。
pub(crate) fn ref_exists(git_dir: &Path, common_dir: &Path, ref_name: &str) -> bool {
    if git_dir.join(ref_name).is_file() || common_dir.join(ref_name).is_file() {
        return true;
    }
    let has_in_packed = |base: &Path| -> bool {
        match fs::read_to_string(base.join("packed-refs")) {
            Ok(packed) => packed.lines().any(|line| {
                let line = line.trim();
                !line.is_empty()
                    && !line.starts_with('#')
                    && !line.starts_with('^')
                    && line
                        .split_once(' ')
                        .map(|(sha, name)| name.trim() == ref_name && is_commit_hash(sha))
                        .unwrap_or(false)
            }),
            Err(_) => false,
        }
    };
    has_in_packed(common_dir) || (git_dir != common_dir && has_in_packed(git_dir))
}

/// 一次 `git rev-list --left-right --count HEAD...<upstream_ref>` 拿 ahead/behind。
fn ahead_behind(dir: &Path, branch: &str, upstream_ref: &str) -> Option<(u32, u32)> {
    let try_rev = |spec: &str| -> Option<(u32, u32)> {
        let output = Command::new("git")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .arg("-C")
            .arg(dir)
            .arg("rev-list")
            .arg("--left-right")
            .arg("--count")
            .arg(spec)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&output.stdout);
        let mut it = s.split_whitespace();
        let a: u32 = it.next()?.parse().ok()?;
        let b: u32 = it.next()?.parse().ok()?;
        Some((a, b))
    };

    try_rev(&format!("HEAD...{upstream_ref}"))
        .or_else(|| try_rev(&format!("HEAD...origin/{branch}")))
}

/// 收集 loose 的标签 ref（refs/tags 下可能有子目录）。
fn collect_loose_tags(dir: &Path, prefix: &str, out: &mut Vec<(String, String)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let ref_name = format!("{prefix}/{name}");
        if ft.is_dir() {
            collect_loose_tags(&entry.path(), &ref_name, out);
        } else if ft.is_file() {
            if let Ok(content) = fs::read_to_string(entry.path()) {
                let sha = content.trim();
                if is_commit_hash(sha) {
                    out.push((ref_name, sha.to_ascii_lowercase()));
                }
            }
        }
    }
}

/// 解析 packed-refs 中所有 refs/tags/*，返回 (完整 ref 名, 指向对象, 解引用后的 commit)。
fn packed_tags(base: &Path) -> Vec<(String, String, Option<String>)> {
    let Ok(packed) = fs::read_to_string(base.join("packed-refs")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut pending: Option<(String, String)> = None;
    for line in packed.lines() {
        let line = line.trim_end();
        if let Some(peeled) = line.strip_prefix('^') {
            if let Some((name, sha)) = pending.take() {
                if is_commit_hash(peeled) {
                    out.push((name, sha, Some(peeled.to_ascii_lowercase())));
                } else {
                    out.push((name, sha, None));
                }
            }
            continue;
        }
        if let Some(prev) = pending.take() {
            out.push((prev.0, prev.1, None));
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((sha, name)) = line.split_once(' ') {
            let name = name.trim();
            if name.starts_with("refs/tags/") && is_commit_hash(sha) {
                pending = Some((name.to_string(), sha.to_ascii_lowercase()));
            }
        }
    }
    if let Some((name, sha)) = pending {
        out.push((name, sha, None));
    }
    out
}

/// 读 HEAD 指向的 commit 上所有标签（轻量 + annotated，纯文件优先）。
fn tags_at_head(git_dir: &Path, common_dir: &Path, repo_dir: &Path, head: &str) -> Vec<String> {
    let mut tags: BTreeSet<String> = BTreeSet::new();
    let mut loose: Vec<(String, String)> = Vec::new();
    collect_loose_tags(&common_dir.join("refs/tags"), "refs/tags", &mut loose);
    if git_dir != common_dir {
        collect_loose_tags(&git_dir.join("refs/tags"), "refs/tags", &mut loose);
    }

    let mut has_unresolved_loose = false;
    for (ref_name, sha) in &loose {
        if sha.eq_ignore_ascii_case(head) {
            if let Some(short) = ref_name.strip_prefix("refs/tags/") {
                tags.insert(short.to_string());
            }
        } else {
            // 可能是 annotated tag（ref 指向 tag 对象而非 commit），用 git 兜底解析
            has_unresolved_loose = true;
        }
    }

    let mut packed: Vec<(String, String, Option<String>)> = packed_tags(common_dir);
    if git_dir != common_dir {
        packed.extend(packed_tags(git_dir));
    }
    for (ref_name, sha, peeled) in packed {
        let matches = sha.eq_ignore_ascii_case(head)
            || peeled
                .as_deref()
                .map(|p| p.eq_ignore_ascii_case(head))
                .unwrap_or(false);
        if matches {
            if let Some(short) = ref_name.strip_prefix("refs/tags/") {
                tags.insert(short.to_string());
            }
        }
    }

    if has_unresolved_loose {
        if let Ok(output) = Command::new("git")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .arg("-C")
            .arg(repo_dir)
            .arg("tag")
            .arg("--points-at")
            .arg(head)
            .output()
        {
            if output.status.success() {
                for line in String::from_utf8_lossy(&output.stdout).lines() {
                    let t = line.trim();
                    if !t.is_empty() {
                        tags.insert(t.to_string());
                    }
                }
            }
        }
    }

    tags.into_iter().collect()
}

fn alternates_of(object_dir: &Path) -> Vec<PathBuf> {
    let Ok(content) = fs::read_to_string(object_dir.join("info/alternates")) else {
        return Vec::new();
    };
    content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|line| {
            let p = PathBuf::from(line);
            let resolved = if p.is_absolute() {
                p
            } else {
                object_dir.join(p)
            };
            resolved.canonicalize().unwrap_or(resolved)
        })
        .collect()
}

fn invalid_details(dir: &Path, dir_name: String) -> RepoDetails {
    let dot_git = dir.join(".git");
    RepoDetails {
        info: RepoInfo {
            path: dir.to_path_buf(),
            name: dir_name,
            kind: RepoKind::Normal,
            branch: None,
            head: None,
            tags: Vec::new(),
            status: BranchStatus::Invalid,
            dirty: None,
            remote: None,
        },
        kind: RepoKind::Normal,
        git_dir: dot_git.clone(),
        common_dir: dot_git.clone(),
        worktree_root: None,
        shallow: false,
        object_dir: dot_git.join("objects"),
        alternates: Vec::new(),
    }
}

/// 读取仓库完整信息（分支/HEAD/标签/remote/upstream 优先纯文件；必要时调用 git）。
pub(crate) fn read_repo_details(dir: &Path, check_dirty: bool) -> RepoDetails {
    let dir_name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.display().to_string());

    let Some(paths) = resolve_repo_paths(dir) else {
        return invalid_details(dir, dir_name);
    };

    // .git 目录存在但 HEAD 缺失/内容非法（空 .git / 损坏仓库），不能伪装成 detached
    if !head_is_valid(&paths.git_dir) {
        let mut details = invalid_details(dir, dir_name);
        details.kind = paths.kind;
        details.git_dir = paths.git_dir;
        details.common_dir = paths.common_dir;
        details.worktree_root = paths.worktree_root;
        return details;
    }

    let branch = branch_from_head(&paths.git_dir);
    let raw_remote = remote_url_from_config(&paths.common_dir);
    let remote = raw_remote.as_deref().map(sanitize_remote_url);
    let name = raw_remote
        .as_deref()
        .and_then(repo_name_from_remote)
        .unwrap_or(dir_name);
    let head = resolve_head(&paths.git_dir, &paths.common_dir, &branch);
    let tags = match &head {
        Some(h) => tags_at_head(&paths.git_dir, &paths.common_dir, dir, h),
        None => Vec::new(),
    };

    let status = match (&branch, &remote) {
        (None, _) => BranchStatus::Detached,
        (Some(_), None) => BranchStatus::NoRemote,
        (Some(b), Some(_)) => {
            let up_ref = upstream_ref_from_config(&paths.common_dir, b)
                .unwrap_or_else(|| format!("refs/remotes/origin/{b}"));
            if !ref_exists(&paths.git_dir, &paths.common_dir, &up_ref) {
                BranchStatus::NoUpstream
            } else {
                let head_commit = read_ref_commit(
                    &paths.git_dir,
                    &paths.common_dir,
                    &format!("refs/heads/{b}"),
                );
                let up_commit = read_ref_commit(&paths.git_dir, &paths.common_dir, &up_ref);
                match (head_commit, up_commit) {
                    (Some(h), Some(u)) if h == u => BranchStatus::Synced,
                    _ => match ahead_behind(dir, b, &up_ref) {
                        Some((a, bb)) if a == 0 && bb == 0 => BranchStatus::Synced,
                        Some((a, bb)) => BranchStatus::Diverged {
                            ahead: a,
                            behind: bb,
                        },
                        None => BranchStatus::NoUpstream,
                    },
                }
            }
        }
    };

    let dirty = if check_dirty && paths.worktree_root.is_some() {
        git_worktree_dirty(dir)
    } else {
        None
    };

    let shallow =
        paths.common_dir.join("shallow").is_file() || paths.git_dir.join("shallow").is_file();
    let object_dir = paths.common_dir.join("objects");
    let alternates = alternates_of(&object_dir);

    let info = RepoInfo {
        path: dir.to_path_buf(),
        name,
        kind: paths.kind,
        branch,
        head,
        tags,
        status,
        dirty,
        remote,
    };
    RepoDetails {
        info,
        kind: paths.kind,
        git_dir: paths.git_dir,
        common_dir: paths.common_dir,
        worktree_root: paths.worktree_root,
        shallow,
        object_dir,
        alternates,
    }
}

/// 兼容旧接口：只取 RepoInfo。
pub(crate) fn read_repo_info(dir: &Path, check_dirty: bool) -> RepoInfo {
    read_repo_details(dir, check_dirty).info
}

/// 判断工作区是否有改动（含未跟踪文件）。用 `git status --porcelain`，非空即有改动。
/// 返回 None 表示无法检查（git 不可用/命令失败）。
pub(crate) fn git_worktree_dirty(dir: &Path) -> Option<bool> {
    let output = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(dir)
        .arg("status")
        .arg("--porcelain")
        .output();
    match output {
        Ok(o) if o.status.success() => Some(!o.stdout.is_empty()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_name_falls_back_to_directory_for_no_remote() {
        let info = read_repo_info(Path::new("/nonexistent/path/demo"), false);
        assert_eq!(info.name, "demo");
        assert_eq!(info.status, BranchStatus::Invalid);
    }

    #[test]
    fn config_bare_detection() {
        assert!(config_is_bare(
            "[core]\n\trepositoryformatversion = 0\n\tbare = true\n"
        ));
        assert!(!config_is_bare(
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n"
        ));
        assert!(!config_is_bare("[remote \"origin\"]\n\turl = x\n"));
    }
}
