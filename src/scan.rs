// 扫描与仓库元信息解析：优先纯文件读取 .git，必要时才调用 git。

use crate::model::{BranchStatus, RepoInfo};
use crate::remote::{repo_name_from_remote, sanitize_remote_url};
use rayon::prelude::*;
use std::collections::BTreeSet;
use std::ffi::OsStr;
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

pub(crate) fn find_repos(root: &Path, marker: &OsStr) -> Vec<PathBuf> {
    let entries = match fs::read_dir(root) {
        Ok(e) => e,
        Err(_) => {
            SKIPPED_DIRS.fetch_add(1, Ordering::Relaxed);
            return Vec::new();
        }
    };

    let mut has_marker = false;
    let mut subdirs = Vec::new();

    for res in entries {
        let entry = match res {
            Ok(e) => e,
            Err(_) => {
                SKIPPED_DIRS.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        let ft = match entry.file_type() {
            Ok(f) => f,
            Err(_) => {
                SKIPPED_DIRS.fetch_add(1, Ordering::Relaxed);
                continue;
            }
        };
        if ft.is_dir() {
            if entry.file_name() == marker {
                has_marker = true;
            } else {
                subdirs.push(entry.path());
            }
        }
    }

    // 当前目录命中，保留它，不再向下
    if has_marker {
        return vec![root.to_path_buf()];
    }

    // 没命中才并行递归（递归内部已吞掉错误，不再向外传播）
    let results: Vec<Vec<PathBuf>> = subdirs
        .par_iter()
        .map(|sub| find_repos(sub, marker))
        .collect();

    let mut out = Vec::new();
    for r in results {
        out.extend(r);
    }
    out
}

/// 解析 .git 实际路径：普通仓库是目录；worktree/submodule 下 .git 是文件（gitdir: ...）。
/// 返回 None 表示 .git 既不是目录也不是可解析的文件——仓库损坏/权限异常，应显式报告而非当成 detached。
fn git_dir_of(repo: &Path) -> Option<PathBuf> {
    let dot_git = repo.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        if let Ok(s) = fs::read_to_string(&dot_git) {
            if let Some(p) = s.strip_prefix("gitdir:") {
                let p = p.trim();
                let pb = PathBuf::from(p);
                let resolved = if pb.is_absolute() { pb } else { repo.join(pb) };
                return Some(resolved);
            }
        }
        // .git 是文件但内容不是 gitdir: 指向，仍当异常
        return None;
    }
    None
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
/// HEAD = "ref: refs/heads/main" → Some("main")；若为 commit hash → detached → None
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

/// 从 .git/config 读 fetch URL（优先 origin，否则第一个 remote）。
fn remote_url_from_config(git_dir: &Path) -> Option<String> {
    let config = fs::read_to_string(git_dir.join("config")).ok()?;
    let mut first: Option<String> = None;
    let mut current_remote: Option<String> = None;

    for line in config.lines() {
        let line = line.trim();
        if let Some(inner) = line.strip_prefix("[remote ") {
            // [remote "origin"]
            current_remote = inner
                .strip_suffix(']')
                .map(|s| s.trim().trim_matches('"').to_string());
            continue;
        }
        if line.starts_with('[') {
            current_remote = None; // 离开 remote 段
            continue;
        }
        if let Some(remote) = &current_remote {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "url" {
                    let url = v.trim().to_string();
                    if remote == "origin" {
                        return Some(url);
                    }
                    if first.is_none() {
                        first = Some(url);
                    }
                }
            }
        }
    }
    first
}

/// 从 .git/config 的 [branch "<name>"] 段读真实 upstream ref（remote + merge）。
/// 例：cloud 分支段 `remote = origin`、`merge = refs/heads/main` → "refs/remotes/origin/main"。
fn upstream_ref_from_config(git_dir: &Path, branch: &str) -> Option<String> {
    let config = fs::read_to_string(git_dir.join("config")).ok()?;
    let mut in_target = false;
    let mut remote: Option<String> = None;
    let mut merge: Option<String> = None;

    for line in config.lines() {
        let line = line.trim();
        if let Some(inner) = line.strip_prefix("[branch ") {
            // 只在目标分支段内收集，其余 [branch ...] 段不重置 remote/merge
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
    Some(format!("refs/remotes/{remote}/{merge_branch}"))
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
fn read_ref_commit(git_dir: &Path, common_dir: &Path, ref_name: &str) -> Option<String> {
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
/// 用于避免对「线上无此分支 / 未 fetch」的仓库白起一次 git 进程。
fn ref_exists(git_dir: &Path, common_dir: &Path, ref_name: &str) -> bool {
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
/// upstream_ref 由纯文件解析得到（真实上游，非假设同名），如 "refs/remotes/origin/main"。
/// 解析失败（无 upstream 配置）时回退 `origin/<branch>`；都没有则 None（线上无此分支）。
fn ahead_behind(dir: &Path, branch: &str, upstream_ref: &str) -> Option<(u32, u32)> {
    let try_rev = |spec: &str| -> Option<(u32, u32)> {
        let output = Command::new("git")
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

/// 读取仓库信息：分支/HEAD/标签/remote/upstream 全走纯文件（0 次 git）。
/// ahead/behind 优先纯文件 commit 比对（同步仓库直接跳过 git），
/// 只有确实有差异 / 无法纯文件判定的仓库才走一次 rev-list。
/// check_dirty 时对所有有效仓库检查工作区未提交改动。
pub(crate) fn read_repo_info(dir: &Path, check_dirty: bool) -> RepoInfo {
    let dir_name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.display().to_string());

    let Some(git_dir) = git_dir_of(dir) else {
        // .git 存在（扫描时命中）但解析不到真实 git 目录：损坏/权限异常，显式报告
        return RepoInfo {
            path: dir.to_path_buf(),
            name: dir_name,
            branch: None,
            head: None,
            tags: Vec::new(),
            status: BranchStatus::Invalid,
            dirty: None,
            remote: None,
        };
    };
    // .git 目录存在但 HEAD 缺失/内容非法（空 .git / 损坏仓库），不能伪装成 detached
    if !head_is_valid(&git_dir) {
        return RepoInfo {
            path: dir.to_path_buf(),
            name: dir_name,
            branch: None,
            head: None,
            tags: Vec::new(),
            status: BranchStatus::Invalid,
            dirty: None,
            remote: None,
        };
    }

    let common_dir = common_git_dir(&git_dir);
    let branch = branch_from_head(&git_dir);
    let raw_remote = remote_url_from_config(&common_dir);
    let remote = raw_remote.as_deref().map(sanitize_remote_url);
    let name = raw_remote
        .as_deref()
        .and_then(repo_name_from_remote)
        .unwrap_or(dir_name);
    let head = resolve_head(&git_dir, &common_dir, &branch);
    let tags = match &head {
        Some(h) => tags_at_head(&git_dir, &common_dir, dir, h),
        None => Vec::new(),
    };

    let status = match (&branch, &remote) {
        (None, _) => BranchStatus::Detached,
        (Some(_), None) => BranchStatus::NoRemote,
        (Some(b), Some(_)) => {
            let up_ref = upstream_ref_from_config(&common_dir, b)
                .unwrap_or_else(|| format!("refs/remotes/origin/{b}"));
            // upstream ref 本地不存在（线上无此分支 / 未 fetch）：直接判定，不起 git 进程
            if !ref_exists(&git_dir, &common_dir, &up_ref) {
                BranchStatus::NoUpstream
            } else {
                let head_commit =
                    read_ref_commit(&git_dir, &common_dir, &format!("refs/heads/{b}"));
                let up_commit = read_ref_commit(&git_dir, &common_dir, &up_ref);
                match (head_commit, up_commit) {
                    // 两者都能纯文件读到：相等=同步，不等才需要 rev-list 算精确差距
                    (Some(h), Some(u)) if h == u => BranchStatus::Synced,
                    _ => match ahead_behind(dir, b, &up_ref) {
                        Some((a, bb)) if a == 0 && bb == 0 => BranchStatus::Synced,
                        Some((a, bb)) => BranchStatus::Diverged {
                            ahead: a,
                            behind: bb,
                        },
                        None => BranchStatus::NoUpstream, // 空仓库 / 线上无此分支 / 未 fetch
                    },
                }
            }
        }
    };

    // 开启 --dirty 时检查所有有效仓库的本地未提交改动
    let dirty = if check_dirty && status != BranchStatus::Invalid {
        git_worktree_dirty(dir)
    } else {
        None
    };

    RepoInfo {
        path: dir.to_path_buf(),
        name,
        branch,
        head,
        tags,
        status,
        dirty,
        remote,
    }
}

pub(crate) fn git_worktree_dirty(dir: &Path) -> Option<bool> {
    let output = Command::new("git")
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
}
