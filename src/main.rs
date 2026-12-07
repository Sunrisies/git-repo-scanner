use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use std::{fs, io};

/// 递归扫描时因权限/IO 错误跳过的目录数（每次运行开始清零）
static SKIPPED_DIRS: AtomicUsize = AtomicUsize::new(0);

/// 相对线上(origin/同名分支)的状态
#[derive(Debug, Serialize, Clone, PartialEq)]
enum BranchStatus {
    /// 与线上一致
    Synced,
    /// 有差异：ahead 领先线上, behind 落后线上
    Diverged { ahead: u32, behind: u32 },
    /// 本地没有对应的线上分支(线上还没这个分支)
    NoUpstream,
    /// detached HEAD / 读不到分支
    Detached,
    /// 没有任何 remote，没法比
    NoRemote,
    /// .git 存在但读不到/解析失败（损坏或权限问题），不是正常的 detached
    Invalid,
}

impl BranchStatus {
    fn ahead(&self) -> Option<u32> {
        match self {
            BranchStatus::Diverged { ahead, .. } => Some(*ahead),
            BranchStatus::Synced => Some(0),
            _ => None,
        }
    }

    fn behind(&self) -> Option<u32> {
        match self {
            BranchStatus::Diverged { behind, .. } => Some(*behind),
            BranchStatus::Synced => Some(0),
            _ => None,
        }
    }

    /// 距离线上的"总差距"，用于排序；越小越接近线上
    fn distance(&self) -> u32 {
        match self {
            BranchStatus::Diverged { ahead, behind } => ahead + behind,
            BranchStatus::Synced => 0,
            _ => u32::MAX,
        }
    }

    fn label(&self) -> String {
        match self {
            BranchStatus::Synced => "✓ 同步".into(),
            BranchStatus::Diverged { ahead: 0, behind } => format!("↓{behind}"),
            BranchStatus::Diverged { ahead, behind: 0 } => format!("↑{ahead}"),
            BranchStatus::Diverged { ahead, behind } => format!("↑{ahead} ↓{behind}"),
            BranchStatus::NoUpstream => "⊘ 线上无此分支".into(),
            BranchStatus::Detached => "◦ detached".into(),
            BranchStatus::NoRemote => "◦ 无 remote".into(),
            BranchStatus::Invalid => "✗ 读取失败".into(),
        }
    }

    /// 终端 ANSI 前景色码（颜色 + 符号 + 文字三重编码，不单靠颜色也能辨认）
    fn color_code(&self) -> &'static str {
        match self {
            BranchStatus::Synced => "\x1b[32m",           // 绿：一致
            BranchStatus::Diverged { ahead: 0, .. } => "\x1b[31m", // 红：落后，该 pull
            BranchStatus::Diverged { behind: 0, .. } => "\x1b[33m", // 黄：领先，未 push
            BranchStatus::Diverged { .. } => "\x1b[35m",  // 品红：分叉
            BranchStatus::NoUpstream => "\x1b[90m",       // 亮黑/灰：线上无
            BranchStatus::Detached | BranchStatus::NoRemote => "\x1b[2m", // 暗淡：无法比较
            BranchStatus::Invalid => "\x1b[31m", // 红：仓库异常，需要关注
        }
    }
}

#[derive(Debug, Serialize, Clone)]
struct RepoInfo {
    path: PathBuf,
    branch: Option<String>, // None = detached HEAD / 读不到
    status: BranchStatus,
    dirty: Option<bool>, // 仅同步仓库检查：Some(true)=有改动, Some(false)=干净, None=未检查(有版本差异/无法比)
    remote: Option<String>, // None = 没有 remote
}

#[derive(Debug, Serialize)]
struct RepoGroup {
    remote_url: Option<String>, // None = 没有 remote
    repos: Vec<RepoInfo>,
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // 帮助：git-repo-scanner / git-repo-scanner --help / -h
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }

    // 用法 1：git-repo-scanner --find <git地址> [扫描目录]   查询某仓库在本地有哪些副本
    if let Some(pos) = args.iter().position(|a| a == "--find") {
        // 地址和扫描目录都从「非 flag」的参数里取，避免把 --dirty 之类当成目录
        let positional: Vec<&String> = args[pos + 1..]
            .iter()
            .filter(|a| !a.starts_with("--"))
            .collect();
        if positional.is_empty() {
            eprintln!("用法：git-repo-scanner --find <git地址> [扫描目录]...（试试 --help）");
            std::process::exit(2);
        }
        let addr = positional[0].clone();
        let roots: Vec<String> = if positional.len() > 1 {
            positional[1..].iter().map(|s| (*s).clone()).collect()
        } else {
            vec![default_root()]
        };
        return find_by_address(&addr, &roots);
    }

    // 用法 2：git-repo-scanner [--dirty] [--json <路径>] [扫描根目录]...
    //   --dirty：全量扫描时也对「✓ 同步」仓库检查本地未提交改动（慢，准确）
    //   可传多个根目录（如 D:\project C:\），结果合并成一张表/一份 JSON
    let check_dirty = args.iter().any(|a| a == "--dirty");

    // 先把 --json <path> 从参数里摘出来，避免它的路径被当成扫描根目录
    let mut json_override: Option<String> = None;
    let mut roots: Vec<String> = Vec::with_capacity(args.len());
    let mut skip_next = false;
    for (i, a) in args.iter().enumerate() {
        if skip_next {
            skip_next = false;
            continue;
        }
        if a == "--json" {
            match args.get(i + 1) {
                Some(v) if !v.starts_with("--") => {
                    json_override = Some(v.clone());
                    skip_next = true;
                }
                _ => {
                    eprintln!("--json 需要一个路径参数（试试 --help）");
                    std::process::exit(2);
                }
            }
            continue;
        }
        if !a.starts_with("--") {
            roots.push(a.clone());
        }
    }
    if roots.is_empty() {
        roots.push(default_root());
    }
    for r in &roots {
        if !Path::new(r).is_dir() {
            eprintln!("目录不存在：{r}（试试 --help）");
            std::process::exit(2);
        }
    }
    println!("扫描目录：{}", roots.join("  "));
    if check_dirty {
        println!("本地改动检查：开启（--dirty，精确但较慢）");
    } else {
        println!("本地改动检查：关闭（加 --dirty 可开启）");
    }

    // 输出路径：--json <path> 优先，否则当前目录 repos-<目录名>.json（多目录用 first__N 形式）
    let json_path = match json_override {
        Some(p) => p,
        None => {
            let safe = |r: &str| {
                let s = r.trim_end_matches(['/', '\\']);
                let name = s.rsplit(['/', '\\']).next().unwrap_or("root");
                if name.is_empty() { "root".into() } else { name.replace(':', "") }
            };
            let base = safe(&roots[0]);
            let name = if roots.len() == 1 {
                base
            } else {
                format!("{base}__{}目录", roots.len())
            };
            format!("repos-{name}.json")
        }
    };

    let t0 = Instant::now();
    SKIPPED_DIRS.store(0, Ordering::Relaxed);
    // 多个根目录并行扫描（每个 find_repos 内部还会再并行递归，权限错误跳过）
    let per_root: Vec<Vec<PathBuf>> = roots
        .par_iter()
        .map(|r| find_repos(Path::new(r), OsStr::new(".git")))
        .collect();
    let mut repos = Vec::new();
    for r in per_root {
        repos.extend(r);
    }
    let scan_ms = t0.elapsed().as_millis();
    println!("找到 {} 个仓库", repos.len());
    let skipped = SKIPPED_DIRS.load(Ordering::Relaxed);
    if skipped > 0 {
        println!("跳过 {} 个无法读取的目录（权限/IO 错误）", skipped);
    }
    println!("目录扫描耗时 {} ms", scan_ms);

    // 2. 读取每个仓库的分支/remote/状态（纯文件优先），可选并发检查同步仓库的本地改动
    let t1 = Instant::now();
    let infos: Vec<RepoInfo> = repos
        .par_iter()
        .map(|dir| {
            let (branch, remote, status, dirty) = read_repo_info(dir, check_dirty);
            RepoInfo {
                path: dir.clone(),
                branch,
                status,
                dirty,
                remote,
            }
        })
        .collect();
    let info_ms = t1.elapsed().as_millis();
    if check_dirty {
        let n_dirty = infos.iter().filter(|r| r.dirty.is_some()).count();
        println!(
            "git 查询耗时 {} ms（含 {} 个同步仓库的本地改动检查，较慢）",
            info_ms, n_dirty
        );
    } else {
        println!("git 查询耗时 {} ms", info_ms);
    }

    // 3. 按 remote 分组
    let groups = group_by_remote(&infos);

    // 3. JSON
    let json = serde_json::to_string_pretty(&groups)?;
    fs::write(&json_path, &json)?;
    println!("已写入 {json_path}");

    // 4. 表格
    print_table(&groups);

    Ok(())
}
pub fn find_repos(root: &Path, marker: &OsStr) -> Vec<PathBuf> {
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

/// 判断 .git/HEAD 是否是一个合法的 git HEAD：
/// - "ref: xxx"（符号引用，通常是分支）→ 合法
/// - 40 位十六进制 commit hash（真正的 detached HEAD）→ 合法
/// - 文件缺失 / 内容为空 / 其它乱七八糟的内容 → 非法（空 .git / 损坏仓库）
fn head_is_valid(git_dir: &Path) -> bool {
    let head = match fs::read_to_string(git_dir.join("HEAD")) {
        Ok(h) => h.trim().to_string(),
        Err(_) => return false,
    };
    head.starts_with("ref: ")
        || (head.len() == 40 && head.chars().all(|c| c.is_ascii_hexdigit()))
}

/// 从 .git/HEAD 读当前分支名（纯文件，0 次 git 启动）。
/// HEAD = "ref: refs/heads/main" → Some("main")；若为 commit hash → detached → None
fn branch_from_head(git_dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    head.strip_prefix("ref: refs/heads/")
        .map(|s| s.trim().to_string())
}

/// 从 .git/config 读 fetch URL（优先 origin，否则第一个 remote）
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

/// 纯文件读一个 ref 的 commit（.git/<ref_name>，或查 packed-refs）。
/// 只接受 40 位十六进制；symbolic ref 极少见，返回 None 让上层走 rev-list 兜底。
fn read_ref_commit(git_dir: &Path, ref_name: &str) -> Option<String> {
    let path = git_dir.join(ref_name);
    if let Ok(s) = fs::read_to_string(&path) {
        let s = s.trim().to_string();
        if s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(s);
        }
    }
    // packed-refs：`<sha> <refname>`
    if let Ok(packed) = fs::read_to_string(git_dir.join("packed-refs")) {
        for line in packed.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((sha, name)) = line.split_once(' ') {
                if name.trim() == ref_name && sha.len() == 40 {
                    return Some(sha.to_string());
                }
            }
        }
    }
    None
}

/// 纯文件判断一个 ref 是否本地存在（loose 文件，或 packed-refs 里有一行）。
/// 用于避免对「线上无此分支 / 未 fetch」的仓库白起一次 git 进程。
fn ref_exists(git_dir: &Path, ref_name: &str) -> bool {
    if git_dir.join(ref_name).is_file() {
        return true;
    }
    match fs::read_to_string(git_dir.join("packed-refs")) {
        Ok(packed) => packed.lines().any(|line| {
            let line = line.trim();
            !line.is_empty()
                && !line.starts_with('#')
                && !line.starts_with('^')
                && line
                    .split_once(' ')
                    .map(|(sha, name)| name.trim() == ref_name && sha.len() == 40)
                    .unwrap_or(false)
        }),
        Err(_) => false,
    }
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

/// 读取仓库信息：分支 + remote + upstream ref 全走纯文件（0 次 git）。
/// ahead/behind 优先纯文件 commit 比对（同步仓库直接跳过 git），
/// 只有确实有差异 / 无法纯文件判定的仓库才走一次 rev-list。
/// 返回值： (branch, remote, status, dirty)
///   dirty = check_dirty 且 status==Synced 时检查（Some(true)=有改动, Some(false)=干净）；否则 None。
fn read_repo_info(
    dir: &Path,
    check_dirty: bool,
) -> (Option<String>, Option<String>, BranchStatus, Option<bool>) {
    let git_dir = match git_dir_of(dir) {
        Some(g) => g,
        None => {
            // .git 存在（扫描时命中）但解析不到真实 git 目录：损坏/权限异常，显式报告
            return (None, None, BranchStatus::Invalid, None);
        }
    };
    // .git 目录存在但 HEAD 缺失/内容非法（空 .git / 损坏仓库），不能伪装成 detached
    if !head_is_valid(&git_dir) {
        return (None, None, BranchStatus::Invalid, None);
    }
    let branch = branch_from_head(&git_dir);
    let remote = remote_url_from_config(&git_dir);

    let status = match (&branch, &remote) {
        (None, _) => BranchStatus::Detached,
        (Some(_), None) => BranchStatus::NoRemote,
        (Some(b), Some(_)) => {
            let up_ref = upstream_ref_from_config(&git_dir, b)
                .unwrap_or_else(|| format!("refs/remotes/origin/{b}"));
            // 纯文件 commit 比对：HEAD vs 真实 upstream
            let head_commit = read_ref_commit(&git_dir, &format!("refs/heads/{b}"));
            let up_commit = read_ref_commit(&git_dir, &up_ref);

            // upstream ref 本地不存在（线上无此分支 / 未 fetch）：直接判定，不起 git 进程
            if !ref_exists(&git_dir, &up_ref) {
                return (
                    Some(b.clone()),
                    remote,
                    BranchStatus::NoUpstream,
                    None,
                );
            }

            match (head_commit, up_commit) {
                // 两者都能纯文件读到：相等=同步，不等才需要 rev-list 算精确差距
                (Some(h), Some(u)) if h == u => BranchStatus::Synced,
                _ => match ahead_behind(dir, b, &up_ref) {
                    Some((a, bb)) if a == 0 && bb == 0 => BranchStatus::Synced,
                    Some((a, bb)) => BranchStatus::Diverged { ahead: a, behind: bb },
                    None => BranchStatus::NoUpstream, // 空仓库 / 线上无此分支 / 未 fetch
                },
            }
        }
    };

    // 只有开启 --dirty 且仓库同步时，才用精确的 git status 检查本地未提交改动
    let dirty = if check_dirty && status == BranchStatus::Synced {
        Some(git_worktree_dirty(dir))
    } else {
        None
    };

    (branch, remote, status, dirty)
}

/// 归一化 git 地址：统一小写、去尾部 .git，用于宽松匹配（ssh/https 协议前缀不同也能比）
fn normalize_addr(a: &str) -> String {
    let mut s = a.trim().to_lowercase();
    if let Some(stripped) = s.strip_suffix(".git") {
        s = stripped.to_string();
    }
    s
}

/// 分支列的显示：异常仓库不显示 <detached>（容易误导），改显示 <异常>
fn branch_label(branch: &Option<String>, status: &BranchStatus) -> String {
    if *status == BranchStatus::Invalid {
        return "<异常>".into();
    }
    branch.clone().unwrap_or_else(|| "<detached>".into())
}

/// 判断工作区是否有改动（含未跟踪文件）。用 `git status --porcelain`，非空即有改动。
/// 精确但慢（要刷新 index），仅用于 --find（仓库数量少）。
fn git_worktree_dirty(dir: &Path) -> bool {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("status")
        .arg("--porcelain")
        .output();
    match output {
        Ok(o) => o.status.success() && !o.stdout.is_empty(),
        Err(_) => false, // 不是 git 仓库等
    }
}

/// 查询某个 git 地址在本地有哪些副本：数量、分支、是否最新、是否有本地改动。
fn find_by_address(addr: &str, roots: &[String]) -> io::Result<()> {
    for r in roots {
        if !Path::new(r).is_dir() {
            eprintln!("目录不存在：{r}（试试 --help）");
            std::process::exit(2);
        }
    }

    let needle = normalize_addr(addr);
    SKIPPED_DIRS.store(0, Ordering::Relaxed);
    let per_root: Vec<Vec<PathBuf>> = roots
        .par_iter()
        .map(|r| find_repos(Path::new(r), OsStr::new(".git")))
        .collect();
    let mut repos = Vec::new();
    for r in per_root {
        repos.extend(r);
    }
    let skipped = SKIPPED_DIRS.load(Ordering::Relaxed);

    // 并发收集：remote 匹配地址的仓库（dirty 检查一并并发，不串行）
    let matched: Vec<(PathBuf, Option<String>, BranchStatus, bool)> = repos
        .par_iter()
        .filter_map(|dir| {
            let (branch, remote, status, _dirty) = read_repo_info(dir, false);
            let ok = remote
                .as_deref()
                .map(|r| normalize_addr(r) == needle)
                .unwrap_or(false);
            ok.then(|| {
                let dirty = git_worktree_dirty(dir);
                (dir.clone(), branch, status, dirty)
            })
        })
        .collect();

    println!("仓库地址：{addr}");
    println!("扫描目录：{}", roots.join("  "));
    if skipped > 0 {
        println!("跳过 {} 个无法读取的目录（权限/IO 错误）", skipped);
    }
    println!("本地副本：{} 个", matched.len());
    println!();

    if matched.is_empty() {
        println!("未找到该仓库的本地副本。");
        return Ok(());
    }

    for (dir, branch, status, dirty) in &matched {
        let branch_s = branch_label(branch, status);
        let dirty_s = if *dirty { "有改动" } else { "干净" };
        // Diff 列着色
        let diff = format!("{}{}{}", status.color_code(), status.label(), "\x1b[0m");
        println!(
            "{}\x1b[2m  {}  {}\x1b[0m  {}",
            dir.display(),
            branch_s,
            diff,
            dirty_s,
        );
    }

    println!();
    println!("是否最新：{}", status_legend());
    println!("本地改动：git status 是否有未提交变更（含未跟踪文件）");
    Ok(())
}

/// 默认扫描根目录：优先 SEARCH_ROOT 环境变量，否则用当前工作目录（跨平台）。
fn default_root() -> String {
    if let Ok(v) = std::env::var("SEARCH_ROOT") {
        let v = v.trim().to_string();
        if !v.is_empty() {
            return v;
        }
    }
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| ".".into())
}

/// 打印中文帮助信息
fn print_help() {
    println!("git-repo-scanner — 扫描本地 git 仓库并按线上分支状态汇总\n");
    println!("用法：");
    println!("  git-repo-scanner [--dirty] [--json <路径>] [扫描根目录]...  全量扫描并按 remote 分组输出表格（可传多个盘/目录）");
    println!("  git-repo-scanner --find <git地址> [扫描目录]...    查询某仓库在本地有哪些副本\n");
    println!("参数：");
    println!("  [扫描根目录]    可传多个（如 D:\\project C:\\），默认当前目录（可用 SEARCH_ROOT 覆盖）");
    println!("  --dirty         全量扫描时也对「✓ 同步」仓库检查本地未提交改动（精确但较慢）");
    println!("  --find <地址>   按仓库地址宽松匹配（ssh/https 协议前缀不同也能比，忽略大小写与尾部 .git）");
    println!("  --json <路径>   指定 JSON 输出路径（默认写入当前目录 repos-<目录名>.json）");
    println!("\n环境变量：");
    println!("  SEARCH_ROOT     默认扫描根目录（优先级高于当前目录）\n");
    println!("示例：");
    println!("  git-repo-scanner");
    println!("  git-repo-scanner --dirty D:\\project C:\\");
    println!("  git-repo-scanner --find github.com/foo/bar D:/project\n");
    println!("状态符号：{}
", status_legend());
    println!("输出：");
    println!("  结果写入 repos-<目录名>.json，同时在终端打印分组表格。");
    println!("  Diff 列为相对线上 origin/同名分支的差距（↑ 领先 / ↓ 落后），基于本地上次 fetch 的缓存，不自动 fetch。");
}

/// 各状态的中文含义（供 find 说明复用）
fn status_legend() -> String {
    "✓ 同步=与线上一致  ↑=领先未push  ↓=落后需pull  ⊘=线上无此分支  ◦=无法比较  ✗=读取失败".into()
}/// 按 remote URL 分组；没有 remote 的归到最后一组
fn group_by_remote(repos: &[RepoInfo]) -> Vec<RepoGroup> {
    let mut map: HashMap<String, Vec<RepoInfo>> = HashMap::new();
    let mut no_remote: Vec<RepoInfo> = Vec::new();

    for info in repos {
        match &info.remote {
            Some(url) => map.entry(url.clone()).or_default().push(info.clone()),
            None => no_remote.push(info.clone()),
        }
    }

    let mut groups: Vec<RepoGroup> = map
        .into_iter()
        .map(|(url, mut repos)| {
            sort_repos(&mut repos);
            RepoGroup {
                remote_url: Some(url),
                repos,
            }
        })
        .collect();

    // 多目录对应同一仓库地址的组排前面（本地副本多的在前），数量相同再按 URL 排
    groups.sort_by(|a, b| {
        b.repos
            .len()
            .cmp(&a.repos.len())
            .then_with(|| a.remote_url.cmp(&b.remote_url))
    });

    if !no_remote.is_empty() {
        sort_repos(&mut no_remote);
        groups.push(RepoGroup {
            remote_url: None,
            repos: no_remote,
        });
    }

    groups
}

/// 同 remote 内排序：先按 branch，同分支的按「离线上最近」优先。
/// 判定用 behind（落后线上几个提交）为主、ahead 为辅，都一样再按路径。
fn sort_repos(repos: &mut [RepoInfo]) {
    repos.sort_by(|a, b| {
        a.branch
            .cmp(&b.branch)
            .then_with(|| {
                let ka = (a.status.behind(), a.status.ahead());
                let kb = (b.status.behind(), b.status.ahead());
                // None(无线上) 排到有值的后面
                match (ka.1.is_some(), kb.1.is_some()) {
                    (true, true) => a.status.distance().cmp(&b.status.distance()),
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    (false, false) => std::cmp::Ordering::Equal,
                }
            })
            .then_with(|| a.path.cmp(&b.path))
    });
}

// ---------- 表格输出 ----------

fn display_width(s: &str) -> usize {
    s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

fn pad(s: &str, w: usize) -> String {
    let d = display_width(s);
    if d >= w {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(w - d))
    }
}

fn print_table(groups: &[RepoGroup]) {
    const RESET: &str = "\x1b[0m";
    const DIM: &str = "\x1b[2m";
    const TREE_MID: &str = "├─";
    const TREE_LAST: &str = "└─";
    const CONT: &str = "│"; // 中间项下探的竖线，让子行与父项对齐
    const INDENT: &str = "  "; // 子行相对路径的缩进

    // 先算列宽（用纯文本，不含 ANSI 码）
    let mut branch_w = display_width("Branch");
    let mut diff_w = display_width("Diff");
    let mut dirty_w = display_width("本地改动");
    for g in groups {
        for r in &g.repos {
            let b = branch_label(&r.branch, &r.status);
            branch_w = branch_w.max(display_width(&b));
            diff_w = diff_w.max(display_width(&r.status.label()));
            dirty_w = dirty_w.max(display_width(&dirty_label(r.dirty)));
        }
    }

    // 表头
    let head_indent = format!("{TREE_MID} {INDENT}");
    println!(
        "{DIM}{}{}  {}  {}{RESET}",
        " ".repeat(display_width(&head_indent)),
        pad("Branch", branch_w),
        pad("Diff", diff_w),
        pad("本地改动", dirty_w),
    );

    for (idx, g) in groups.iter().enumerate() {
        if idx > 0 {
            println!(); // 仓库之间空一行
        }
        // 组头：Remote URL 只出现一次
        let url = g.remote_url.clone().unwrap_or_else(|| "<无 remote>".into());
        println!("{DIM}{url}{RESET}");

        let n = g.repos.len();
        for (i, r) in g.repos.iter().enumerate() {
            let is_last = i + 1 == n;
            let twig = if is_last { TREE_LAST } else { TREE_MID };
            let stem = if is_last { " " } else { CONT }; // 子行延续竖线
            let branch = branch_label(&r.branch, &r.status);

            // 路径行
            println!("{twig} {}", r.path.display());
            // Branch / Diff / 本地改动 子行，缩进到路径下
            let diff = format!(
                "{}{}{}",
                r.status.color_code(),
                pad(&r.status.label(), diff_w),
                RESET
            );
            let dirty = dirty_label(r.dirty);
            let dirty_colored = match r.dirty {
                Some(true) => format!("\x1b[31m{}{RESET}", pad(&dirty, dirty_w)),
                Some(false) => format!("\x1b[32m{}{RESET}", pad(&dirty, dirty_w)),
                None => format!("{DIM}{}{RESET}", pad(&dirty, dirty_w)),
            };
            println!(
                "{DIM}{stem}{RESET}{INDENT}{}  {diff}  {dirty_colored}",
                pad(&branch, branch_w)
            );
        }
    }

    println!(
        "\n注：Diff 为相对线上 origin/同名分支的差距（↑ 领先 / ↓ 落后），基于本地上次 fetch 的缓存，不自动 fetch。"
    );
    println!("本地改动：仅在「✓ 同步」且加 --dirty 时检查（有版本差异的仓库不叠加检查）；红=有改动  绿=干净  灰=未检查。");
    println!("颜色：绿=同步  黄=领先未push  红=落后需pull  品红=分叉  灰=线上无此分支/无法比较。");
    println!("同一 Remote 为一组（只显示一次 URL，空行分隔）；组内同分支按「离线上最近」排序（差距小在前）。");
}

/// dirty 的显示文案：None=未检查（有版本差异/无法比）
fn dirty_label(dirty: Option<bool>) -> String {
    match dirty {
        Some(true) => "有改动".into(),
        Some(false) => "干净".into(),
        None => "—".into(),
    }
}
