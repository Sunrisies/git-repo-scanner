// 保留 Rust 1.85 MSRV：let-chains 到 1.88 才稳定，因此这里不合并嵌套 if。
#![allow(clippy::collapsible_if)]

use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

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
            BranchStatus::Synced => "\x1b[32m",                    // 绿：一致
            BranchStatus::Diverged { ahead: 0, .. } => "\x1b[31m", // 红：落后，该 pull
            BranchStatus::Diverged { behind: 0, .. } => "\x1b[33m", // 黄：领先，未 push
            BranchStatus::Diverged { .. } => "\x1b[35m",           // 品红：分叉
            BranchStatus::NoUpstream => "\x1b[90m",                // 亮黑/灰：线上无
            BranchStatus::Detached | BranchStatus::NoRemote => "\x1b[2m", // 暗淡：无法比较
            BranchStatus::Invalid => "\x1b[31m",                   // 红：仓库异常，需要关注
        }
    }
}

#[derive(Debug, Serialize, Clone)]
struct RepoInfo {
    path: PathBuf,
    name: String,
    branch: Option<String>, // None = detached HEAD / 读不到
    head: Option<String>,   // HEAD commit（完整 SHA），读不到为 None
    tags: Vec<String>,      // 指向 HEAD 的标签名
    status: BranchStatus,
    dirty: Option<bool>, // Some(true)=有改动, Some(false)=干净, None=未检查/无法检查
    remote: Option<String>, // 已脱敏；None = 没有 remote
}

#[derive(Debug, Serialize)]
struct RepoGroup {
    group_by: &'static str,
    key: String,
    name: String,
    remote_url: Option<String>, // 同源分组的展示地址（已脱敏）；同名分组为 None
    repos: Vec<RepoInfo>,
}

#[derive(Debug, Serialize)]
struct FindResult {
    address: String,
    roots: Vec<String>,
    count: usize,
    skipped_dirs: usize,
    repos: Vec<RepoInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputFormat {
    Table,
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupBy {
    Remote,
    Name,
}

impl GroupBy {
    fn as_str(self) -> &'static str {
        match self {
            GroupBy::Remote => "remote",
            GroupBy::Name => "name",
        }
    }
}

#[derive(Debug)]
struct Options {
    roots: Vec<String>,
    check_dirty: bool,
    json_path: Option<String>,
    format: OutputFormat,
    group_by: GroupBy,
    find: Option<String>,
}

enum ParseOutcome {
    Run(Options),
    Help,
    Version,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(ParseOutcome::Help) => print_help(),
        Ok(ParseOutcome::Version) => print_version(),
        Ok(ParseOutcome::Run(opts)) => {
            if let Err(msg) = validate_roots(&opts.roots) {
                eprintln!("{msg}");
                std::process::exit(2);
            }
            if let Err(msg) = run(opts) {
                eprintln!("错误：{msg}");
                std::process::exit(1);
            }
        }
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    }
}

fn parse_args(args: &[String]) -> Result<ParseOutcome, String> {
    // 无参数或显式帮助：显示中文帮助
    if args.is_empty() {
        return Ok(ParseOutcome::Help);
    }

    let mut opts = Options {
        roots: Vec::new(),
        check_dirty: false,
        json_path: None,
        format: OutputFormat::Table,
        group_by: GroupBy::Remote,
        find: None,
    };
    let mut i = 0;
    let mut positional_only = false;
    while i < args.len() {
        let a = &args[i];
        if positional_only {
            opts.roots.push(a.clone());
            i += 1;
            continue;
        }
        match a.as_str() {
            "--help" | "-h" => return Ok(ParseOutcome::Help),
            "--version" | "-V" => return Ok(ParseOutcome::Version),
            "--" => {
                positional_only = true;
                i += 1;
            }
            "--dirty" => {
                opts.check_dirty = true;
                i += 1;
            }
            "--json" => {
                opts.json_path = Some(take_value(args, &mut i, "--json")?);
            }
            "--format" => {
                let v = take_value(args, &mut i, "--format")?;
                opts.format = parse_format(&v)?;
            }
            "--group-by" => {
                let v = take_value(args, &mut i, "--group-by")?;
                opts.group_by = parse_group_by(&v)?;
            }
            "--find" => {
                opts.find = Some(take_value(args, &mut i, "--find")?);
            }
            s if s.starts_with("--json=") => {
                opts.json_path = Some(non_empty_value(s, "--json=", "--json")?);
                i += 1;
            }
            s if s.starts_with("--format=") => {
                let v = non_empty_value(s, "--format=", "--format")?;
                opts.format = parse_format(&v)?;
                i += 1;
            }
            s if s.starts_with("--group-by=") => {
                let v = non_empty_value(s, "--group-by=", "--group-by")?;
                opts.group_by = parse_group_by(&v)?;
                i += 1;
            }
            s if s.starts_with("--find=") => {
                opts.find = Some(non_empty_value(s, "--find=", "--find")?);
                i += 1;
            }
            s if s.starts_with('-') && s != "-" => {
                return Err(format!("未知参数：{s}（试试 --help）"));
            }
            _ => {
                opts.roots.push(a.clone());
                i += 1;
            }
        }
    }

    if opts.roots.is_empty() {
        opts.roots.push(default_root());
    }
    Ok(ParseOutcome::Run(opts))
}

fn take_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    let v = args
        .get(*i + 1)
        .ok_or_else(|| format!("{flag} 需要一个参数（试试 --help）"))?;
    if v.starts_with('-') && v != "-" {
        return Err(format!("{flag} 需要一个参数（试试 --help）"));
    }
    *i += 2;
    Ok(v.clone())
}

fn non_empty_value(arg: &str, prefix: &str, flag: &str) -> Result<String, String> {
    let v = &arg[prefix.len()..];
    if v.is_empty() {
        Err(format!("{flag} 需要一个参数（试试 --help）"))
    } else {
        Ok(v.to_string())
    }
}

fn parse_format(v: &str) -> Result<OutputFormat, String> {
    match v {
        "table" => Ok(OutputFormat::Table),
        "json" => Ok(OutputFormat::Json),
        _ => Err(format!(
            "不支持的输出格式：{v}（可选 table / json，试试 --help）"
        )),
    }
}

fn parse_group_by(v: &str) -> Result<GroupBy, String> {
    match v {
        "remote" | "source" | "origin" => Ok(GroupBy::Remote),
        "name" => Ok(GroupBy::Name),
        _ => Err(format!(
            "不支持的分组方式：{v}（可选 remote / name，试试 --help）"
        )),
    }
}

fn validate_roots(roots: &[String]) -> Result<(), String> {
    for r in roots {
        if !Path::new(r).is_dir() {
            return Err(format!("目录不存在：{r}（试试 --help）"));
        }
    }
    Ok(())
}

fn run(opts: Options) -> Result<(), String> {
    if let Some(addr) = &opts.find {
        return find_by_address(addr, &opts.roots, opts.format, opts.json_path.as_deref());
    }

    let t0 = Instant::now();
    SKIPPED_DIRS.store(0, Ordering::Relaxed);
    // 多个根目录并行扫描（每个 find_repos 内部还会再并行递归，权限错误跳过）
    let per_root: Vec<Vec<PathBuf>> = opts
        .roots
        .par_iter()
        .map(|r| find_repos(Path::new(r), OsStr::new(".git")))
        .collect();
    let mut repos = Vec::new();
    for r in per_root {
        repos.extend(r);
    }
    let scan_ms = t0.elapsed().as_millis();
    let skipped = SKIPPED_DIRS.load(Ordering::Relaxed);
    if opts.format == OutputFormat::Table {
        println!("扫描目录：{}", opts.roots.join("  "));
        if opts.check_dirty {
            println!("本地改动检查：开启（--dirty，精确但较慢）");
        } else {
            println!("本地改动检查：关闭（加 --dirty 可开启）");
        }
        println!("找到 {} 个仓库", repos.len());
        if skipped > 0 {
            println!("跳过 {} 个无法读取的目录（权限/IO 错误）", skipped);
        }
        println!("目录扫描耗时 {} ms", scan_ms);
    }

    // 读取每个仓库的分支/HEAD/标签/remote/状态（纯文件优先），可选并发检查本地改动
    let t1 = Instant::now();
    let infos: Vec<RepoInfo> = repos
        .par_iter()
        .map(|dir| read_repo_info(dir, opts.check_dirty))
        .collect();
    let info_ms = t1.elapsed().as_millis();
    if opts.format == OutputFormat::Table {
        if opts.check_dirty {
            let n_checked = infos.iter().filter(|r| r.dirty.is_some()).count();
            println!(
                "git 查询耗时 {} ms（含 {} 个仓库的本地改动检查，较慢）",
                info_ms, n_checked
            );
        } else {
            println!("git 查询耗时 {} ms", info_ms);
        }
    }

    let groups = match opts.group_by {
        GroupBy::Remote => group_by_remote(&infos),
        GroupBy::Name => group_by_name(&infos),
    };

    let json =
        serde_json::to_string_pretty(&groups).map_err(|e| format!("JSON 序列化失败：{e}"))?;

    // 显式 --json <路径> 总是写文件；表格模式且未指定时沿用原来的默认文件名
    if let Some(path) = opts.json_path.as_deref() {
        write_json_file(path, &json)?;
    } else if opts.format == OutputFormat::Table {
        let path = default_json_path(&opts.roots);
        write_json_file(&path, &json)?;
        println!("已写入 {path}");
    }

    match opts.format {
        OutputFormat::Json => println!("{json}"),
        OutputFormat::Table => {
            if let Some(path) = opts.json_path.as_deref() {
                println!("已写入 {path}");
            }
            print_table(&groups, opts.group_by);
        }
    }
    Ok(())
}

fn write_json_file(path: &str, json: &str) -> Result<(), String> {
    let p = Path::new(path);
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建目录 {}：{e}", parent.display()))?;
        }
    }
    fs::write(p, format!("{json}\n")).map_err(|e| format!("无法写入 {path}：{e}"))
}

fn default_json_path(roots: &[String]) -> String {
    let safe = |r: &str| {
        let s = r.trim_end_matches(['/', '\\']);
        let name = s.rsplit(['/', '\\']).next().unwrap_or("root");
        if name.is_empty() {
            "root".into()
        } else {
            name.replace(':', "")
        }
    };
    let base = safe(&roots[0]);
    let name = if roots.len() == 1 {
        base
    } else {
        format!("{base}__{}目录", roots.len())
    };
    format!("repos-{name}.json")
}

fn find_repos(root: &Path, marker: &OsStr) -> Vec<PathBuf> {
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
fn read_repo_info(dir: &Path, check_dirty: bool) -> RepoInfo {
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

/// 隐藏远端地址中的凭据：URL 中的 userinfo（user:pass 或 token）替换成 `***`，
/// 查询参数中敏感字段（token/key/password 等）的值也替换成 `***`。
fn sanitize_remote_url(raw: &str) -> String {
    let s = raw.trim();
    if let Some(scheme_idx) = s.find("://") {
        let scheme_end = scheme_idx + 3;
        let rest = &s[scheme_end..];
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let tail = &rest[authority_end..];
        let mut out = String::new();
        out.push_str(&s[..scheme_end]);
        if let Some(at) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        out.push_str(&mask_query_secrets(tail));
        out
    } else {
        // scp-like 地址（user@host:path）：标准 git 用户名不是凭据，保留；
        // 若出现 user:pass@host:path 这类带密码形式则脱敏。
        if let Some(at) = s.find('@') {
            let before = &s[..at];
            if before.contains(':') && !is_drive_prefix(before) {
                return format!("***@{}", &s[at + 1..]);
            }
        }
        s.to_string()
    }
}

fn is_drive_prefix(s: &str) -> bool {
    s.len() == 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic()
}

fn mask_query_secrets(tail: &str) -> String {
    let Some(q) = tail.find('?') else {
        return tail.to_string();
    };
    let (path, query_and_frag) = tail.split_at(q);
    let query_and_frag = &query_and_frag[1..];
    let (query, frag) = match query_and_frag.split_once('#') {
        Some((q, f)) => (q, Some(f)),
        None => (query_and_frag, None),
    };
    if query.is_empty() {
        return tail.to_string();
    }
    let masked: Vec<String> = query
        .split('&')
        .map(|pair| {
            if let Some((k, _)) = pair.split_once('=') {
                if is_sensitive_query_key(k) {
                    format!("{k}=***")
                } else {
                    pair.to_string()
                }
            } else if is_sensitive_query_key(pair) {
                format!("{pair}=***")
            } else {
                pair.to_string()
            }
        })
        .collect();
    let mut out = format!("{path}?{}", masked.join("&"));
    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    out
}

fn is_sensitive_query_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    [
        "token",
        "auth",
        "password",
        "passwd",
        "pwd",
        "secret",
        "sig",
        "signature",
        "key",
    ]
    .iter()
    .any(|needle| k.contains(needle))
}

/// 归一化 git 地址用于分组/查找：去协议、去凭据/用户信息、统一 ssh scp 形式、
/// 忽略大小写与尾部 .git，得到 `host/owner/repo` 形式的同源标识。
fn normalize_addr(raw: &str) -> String {
    let sanitized = sanitize_remote_url(raw);
    let s = sanitized.trim();
    let has_scheme = s.contains("://");
    let without_scheme = match s.find("://") {
        Some(idx) => &s[idx + 3..],
        None => s,
    };
    // 去掉 authority 中的 userinfo（位于第一个 '/' 和 ':' 之前）
    let after_user = match without_scheme.find('@') {
        Some(at) => {
            let first_slash = without_scheme.find('/').unwrap_or(without_scheme.len());
            let first_colon = without_scheme.find(':').unwrap_or(usize::MAX);
            if at < first_slash && at < first_colon {
                &without_scheme[at + 1..]
            } else {
                without_scheme
            }
        }
        None => without_scheme,
    };
    let mut norm = if !has_scheme && !is_scp_like_local(after_user) {
        // scp-like: host:owner/repo → host/owner/repo
        let maybe_colon = after_user.find(':');
        if let Some(colon) = maybe_colon {
            if !is_drive_prefix(&after_user[..=colon]) {
                let before = &after_user[..colon];
                let after = &after_user[colon + 1..];
                if !before.contains('/') && !before.is_empty() && !after.starts_with("//") {
                    format!("{before}/{after}")
                } else {
                    after_user.to_string()
                }
            } else {
                after_user.to_string()
            }
        } else {
            after_user.to_string()
        }
    } else {
        after_user.to_string()
    };
    norm = norm.to_ascii_lowercase();
    while norm.ends_with('/') {
        norm.pop();
    }
    if let Some(stripped) = norm.strip_suffix(".git") {
        norm = stripped.to_string();
    }
    while norm.ends_with('/') {
        norm.pop();
    }
    norm
}

fn is_scp_like_local(s: &str) -> bool {
    // 本地绝对/相对路径（以 / 或 ./ 或 Windows 盘符开头）不是 scp 地址
    s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || (s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic())
}

/// 从远端地址提取仓库名（路径最后一段，去掉 .git）。
fn repo_name_from_remote(raw: &str) -> Option<String> {
    let sanitized = sanitize_remote_url(raw);
    let s = sanitized.trim();
    let s = s.split(['?', '#']).next().unwrap_or(s);
    let path = if let Some(idx) = s.find("://") {
        let rest = &s[idx + 3..];
        let auth_end = rest.find('/').unwrap_or(rest.len());
        if auth_end == rest.len() {
            return None;
        }
        &rest[auth_end + 1..]
    } else if let Some(at) = s.find('@') {
        let after = &s[at + 1..];
        let colon = after.find(':')?;
        &after[colon + 1..]
    } else if let Some(colon) = s.find(':') {
        if is_drive_prefix(&s[..=colon]) {
            s
        } else {
            &s[colon + 1..]
        }
    } else {
        s
    };
    let path = path.trim_end_matches(['/', '\\']);
    let name = path.rsplit(['/', '\\']).next()?.trim();
    let name = name.strip_suffix(".git").unwrap_or(name);
    if name.is_empty() || name == "." || name == ".." {
        None
    } else {
        Some(name.to_string())
    }
}

/// 分支列的显示：异常仓库不显示 <detached>（容易误导），改显示 <异常>
fn branch_label(branch: &Option<String>, status: &BranchStatus) -> String {
    if *status == BranchStatus::Invalid {
        return "<异常>".into();
    }
    branch.clone().unwrap_or_else(|| "<detached>".into())
}

/// 判断工作区是否有改动（含未跟踪文件）。用 `git status --porcelain`，非空即有改动。
/// 返回 None 表示无法检查（git 不可用/命令失败）。
fn git_worktree_dirty(dir: &Path) -> Option<bool> {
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

/// 查询某个 git 地址在本地有哪些副本：数量、分支、HEAD、标签、是否最新、是否有本地改动。
fn find_by_address(
    addr: &str,
    roots: &[String],
    format: OutputFormat,
    json_path: Option<&str>,
) -> Result<(), String> {
    let clean_addr = sanitize_remote_url(addr);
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
    let mut matched: Vec<RepoInfo> = repos
        .par_iter()
        .filter_map(|dir| {
            let mut info = read_repo_info(dir, false);
            let ok = info
                .remote
                .as_deref()
                .map(|r| normalize_addr(r) == needle)
                .unwrap_or(false);
            if ok {
                info.dirty = git_worktree_dirty(dir);
                Some(info)
            } else {
                None
            }
        })
        .collect();
    matched.sort_by(|a, b| a.path.cmp(&b.path));

    let result = FindResult {
        address: clean_addr.clone(),
        roots: roots.to_vec(),
        count: matched.len(),
        skipped_dirs: skipped,
        repos: matched.clone(),
    };
    let json =
        serde_json::to_string_pretty(&result).map_err(|e| format!("JSON 序列化失败：{e}"))?;
    if let Some(path) = json_path {
        write_json_file(path, &json)?;
    }

    if format == OutputFormat::Json {
        println!("{json}");
        return Ok(());
    }

    println!("仓库地址：{clean_addr}");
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

    for info in &matched {
        let branch = branch_label(&info.branch, &info.status);
        let dirty = dirty_label(info.dirty);
        let diff = format!(
            "{}{}{}",
            info.status.color_code(),
            info.status.label(),
            "\x1b[0m"
        );
        println!(
            "{}\x1b[2m  {}  {}  HEAD {}  tags {}  {}\x1b[0m",
            info.path.display(),
            branch,
            diff,
            short_head(&info.head),
            tags_label(&info.tags),
            dirty,
        );
    }

    println!();
    println!("是否最新：{}", status_legend());
    println!("本地改动：git status 是否有未提交变更（含未跟踪文件）");
    println!("remote 地址中的凭据已脱敏（***）。");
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

fn print_version() {
    println!("git-repo-scanner {}", env!("CARGO_PKG_VERSION"));
}

/// 打印中文帮助信息
fn print_help() {
    println!("git-repo-scanner — 扫描本地 git 仓库并按线上分支状态汇总\n");
    println!("用法：");
    println!(
        "  git-repo-scanner [选项] [扫描根目录]...        全量扫描，按同源/同名分组输出（可传多个盘/目录）"
    );
    println!("  git-repo-scanner --find <git地址> [扫描目录]...  查询某仓库在本地有哪些副本\n");
    println!("参数：");
    println!(
        "  [扫描根目录]          可传多个（如 D:\\project C:\\），默认当前目录（可用 SEARCH_ROOT 覆盖）"
    );
    println!("  --dirty               检查工作区未提交改动（含未跟踪文件，精确但较慢，默认关闭）");
    println!(
        "  --format <table|json> 输出格式：table（默认，终端表格）或 json（打印 JSON 到 stdout）"
    );
    println!(
        "  --group-by <remote|name> 分组方式：remote（默认，同源地址归一化分组）或 name（同名仓库分组）"
    );
    println!(
        "  --json <路径>         将 JSON 写入指定文件（表格模式默认写入 repos-<目录名>.json）"
    );
    println!(
        "  --find <地址>         按仓库地址宽松匹配（ssh/https/scp 形式、大小写、尾部 .git 均可兼容）"
    );
    println!("  --version, -V         显示版本号");
    println!("  --help, -h            显示本帮助\n");
    println!("环境变量：");
    println!("  SEARCH_ROOT     默认扫描根目录（优先级高于当前目录）\n");
    println!("示例：");
    println!("  git-repo-scanner .");
    println!("  git-repo-scanner --dirty D:\\project C:\\");
    println!("  git-repo-scanner --format json --group-by name .");
    println!("  git-repo-scanner --find github.com/foo/bar D:/project\n");
    println!("状态符号：{}\n", status_legend());
    println!("输出字段：");
    println!("  Branch  当前分支（detached 显示 <detached>，异常仓库显示 <异常>）");
    println!(
        "  Diff    相对线上 origin/同名分支的差距（↑ 领先 / ↓ 落后），基于本地上次 fetch 的缓存，不自动 fetch"
    );
    println!("  HEAD    HEAD 指向的 commit 短哈希");
    println!("  Tags    指向 HEAD 的标签（多个用逗号分隔）");
    println!("  本地改动：加 --dirty 时检查；有改动=红  干净=绿  —=未检查/无法检查");
    println!("  凭据：remote 地址中的 userinfo/token 等会自动脱敏为 ***");
    println!("  分组：默认按同源 remote 分组；--group-by name 按仓库同名分组");
}

/// 各状态的中文含义（供 find 说明复用）
fn status_legend() -> String {
    "✓ 同步=与线上一致  ↑=领先未push  ↓=落后需pull  ⊘=线上无此分支  ◦=无法比较  ✗=读取失败".into()
}

/// 按同源（归一化 remote）分组；没有 remote 的归到最后一组。
fn group_by_remote(repos: &[RepoInfo]) -> Vec<RepoGroup> {
    let mut map: HashMap<String, (String, Vec<RepoInfo>)> = HashMap::new();
    let mut no_remote: Vec<RepoInfo> = Vec::new();

    for info in repos {
        match &info.remote {
            Some(url) => {
                let key = normalize_addr(url);
                let entry = map.entry(key).or_insert_with(|| (url.clone(), Vec::new()));
                // 同源不同协议/大小写时，选字典序最小的脱敏地址作为展示，保证稳定
                if url < &entry.0 {
                    entry.0 = url.clone();
                }
                entry.1.push(info.clone());
            }
            None => no_remote.push(info.clone()),
        }
    }

    let mut groups: Vec<RepoGroup> = map
        .into_iter()
        .map(|(key, (display_url, mut repos))| {
            sort_repos(&mut repos);
            let name = repo_name_from_remote(&display_url).unwrap_or_else(|| display_url.clone());
            RepoGroup {
                group_by: GroupBy::Remote.as_str(),
                key,
                name,
                remote_url: Some(display_url),
                repos,
            }
        })
        .collect();

    // 多目录对应同一仓库地址的组排前面（本地副本多的在前），数量相同再按 key 排
    groups.sort_by(|a, b| {
        b.repos
            .len()
            .cmp(&a.repos.len())
            .then_with(|| a.key.cmp(&b.key))
    });

    if !no_remote.is_empty() {
        sort_repos(&mut no_remote);
        groups.push(RepoGroup {
            group_by: GroupBy::Remote.as_str(),
            key: "no-remote".into(),
            name: "无 remote".into(),
            remote_url: None,
            repos: no_remote,
        });
    }

    groups
}

/// 按仓库同名（忽略大小写）分组；同名仓库可来自不同远端。
fn group_by_name(repos: &[RepoInfo]) -> Vec<RepoGroup> {
    let mut map: HashMap<String, Vec<RepoInfo>> = HashMap::new();
    for info in repos {
        let key = info.name.to_ascii_lowercase();
        map.entry(key).or_default().push(info.clone());
    }

    let mut groups: Vec<RepoGroup> = map
        .into_iter()
        .map(|(key, mut repos)| {
            sort_repos(&mut repos);
            let name = repos
                .first()
                .map(|r| r.name.clone())
                .unwrap_or_else(|| key.clone());
            RepoGroup {
                group_by: GroupBy::Name.as_str(),
                key,
                name,
                remote_url: None,
                repos,
            }
        })
        .collect();

    groups.sort_by(|a, b| {
        b.repos
            .len()
            .cmp(&a.repos.len())
            .then_with(|| a.key.cmp(&b.key))
    });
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

fn short_head(head: &Option<String>) -> String {
    match head {
        Some(h) => {
            let chars: Vec<char> = h.chars().collect();
            if chars.len() > 7 {
                chars[..7].iter().collect()
            } else {
                h.clone()
            }
        }
        None => "—".into(),
    }
}

fn tags_label(tags: &[String]) -> String {
    if tags.is_empty() {
        "—".into()
    } else {
        tags.join(",")
    }
}

fn print_table(groups: &[RepoGroup], group_by: GroupBy) {
    const RESET: &str = "\x1b[0m";
    const DIM: &str = "\x1b[2m";
    const TREE_MID: &str = "├─";
    const TREE_LAST: &str = "└─";
    const CONT: &str = "│"; // 中间项下探的竖线，让子行与父项对齐
    const INDENT: &str = "  "; // 子行相对路径的缩进

    // 先算列宽（用纯文本，不含 ANSI 码）
    let mut branch_w = display_width("Branch");
    let mut diff_w = display_width("Diff");
    let mut head_w = display_width("HEAD");
    let mut tags_w = display_width("Tags");
    let mut dirty_w = display_width("本地改动");
    for g in groups {
        for r in &g.repos {
            let b = branch_label(&r.branch, &r.status);
            branch_w = branch_w.max(display_width(&b));
            diff_w = diff_w.max(display_width(&r.status.label()));
            head_w = head_w.max(display_width(&short_head(&r.head)));
            tags_w = tags_w.max(display_width(&tags_label(&r.tags)));
            dirty_w = dirty_w.max(display_width(&dirty_label(r.dirty)));
        }
    }

    // 表头（路径行前缀 `├─ ` 占 3 个显示宽度）
    println!(
        "{DIM}   {}  {}  {}  {}  {}{RESET}",
        pad("Branch", branch_w),
        pad("Diff", diff_w),
        pad("HEAD", head_w),
        pad("Tags", tags_w),
        pad("本地改动", dirty_w),
    );

    for (idx, g) in groups.iter().enumerate() {
        if idx > 0 {
            println!(); // 仓库之间空一行
        }
        // 组头
        let title = match group_by {
            GroupBy::Remote => g.remote_url.clone().unwrap_or_else(|| "<无 remote>".into()),
            GroupBy::Name => format!("同名：{}", g.name),
        };
        println!("{DIM}{title}{RESET}");

        let n = g.repos.len();
        for (i, r) in g.repos.iter().enumerate() {
            let is_last = i + 1 == n;
            let twig = if is_last { TREE_LAST } else { TREE_MID };
            let stem = if is_last { " " } else { CONT }; // 子行延续竖线
            let branch = branch_label(&r.branch, &r.status);

            // 路径行：同名分组时附带展示该仓库的 remote（已脱敏）
            if group_by == GroupBy::Name {
                let remote = r.remote.as_deref().unwrap_or("<无 remote>");
                println!("{twig} {}  {DIM}{remote}{RESET}", r.path.display());
            } else {
                println!("{twig} {}", r.path.display());
            }

            // Branch / Diff / HEAD / Tags / 本地改动 子行，缩进到路径下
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
                "{DIM}{stem}{RESET}{INDENT}{}  {diff}  {}  {}  {dirty_colored}",
                pad(&branch, branch_w),
                pad(&short_head(&r.head), head_w),
                pad(&tags_label(&r.tags), tags_w),
            );
        }
    }

    println!(
        "\n注：Diff 为相对线上 origin/同名分支（或配置的上游分支）的差距（↑ 领先 / ↓ 落后），基于本地上次 fetch 的缓存，不自动 fetch。"
    );
    println!(
        "本地改动：加 --dirty 时检查工作区未提交改动（含未跟踪文件）；红=有改动  绿=干净  灰=未检查/无法检查。"
    );
    println!("颜色：绿=同步  黄=领先未push  红=落后需pull  品红=分叉  灰=线上无此分支/无法比较。");
    println!("分组：默认同源（归一化 remote）为一组；--group-by name 按仓库同名分组。");
    println!("凭据：remote 地址中的用户名/密码/token 等已脱敏为 ***。");
}

/// dirty 的显示文案：None=未检查（未加 --dirty 或无法检查）
fn dirty_label(dirty: Option<bool>) -> String {
    match dirty {
        Some(true) => "有改动".into(),
        Some(false) => "干净".into(),
        None => "—".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(path: &str, name: &str, remote: Option<&str>, branch: Option<&str>) -> RepoInfo {
        RepoInfo {
            path: PathBuf::from(path),
            name: name.to_string(),
            branch: branch.map(str::to_string),
            head: Some("0123456789abcdef0123456789abcdef01234567".into()),
            tags: vec![],
            status: BranchStatus::Synced,
            dirty: None,
            remote: remote.map(sanitize_remote_url),
        }
    }

    #[test]
    fn sanitize_hides_userinfo_and_tokens() {
        assert_eq!(
            sanitize_remote_url("https://ghp_secret123@github.com/acme/demo.git"),
            "https://***@github.com/acme/demo.git"
        );
        assert_eq!(
            sanitize_remote_url("https://user:pass@github.com/acme/demo.git"),
            "https://***@github.com/acme/demo.git"
        );
        assert_eq!(
            sanitize_remote_url("ssh://git@github.com/acme/demo.git"),
            "ssh://***@github.com/acme/demo.git"
        );
        assert_eq!(
            sanitize_remote_url("git@github.com:acme/demo.git"),
            "git@github.com:acme/demo.git"
        );
        assert_eq!(
            sanitize_remote_url("https://github.com/acme/demo.git"),
            "https://github.com/acme/demo.git"
        );
    }

    #[test]
    fn sanitize_masks_sensitive_query_params() {
        let masked =
            sanitize_remote_url("https://host/repo.git?token=abc123&ref=main&access_token=xyz");
        assert_eq!(
            masked,
            "https://host/repo.git?token=***&ref=main&access_token=***"
        );
        assert!(!masked.contains("abc123"));
        assert!(!masked.contains("xyz"));
    }

    #[test]
    fn normalize_unifies_protocols_credentials_and_case() {
        let expected = "github.com/acme/demo";
        assert_eq!(
            normalize_addr("https://ghp_secret@github.com/Acme/Demo.git"),
            expected
        );
        assert_eq!(normalize_addr("git@github.com:acme/demo.git"), expected);
        assert_eq!(normalize_addr("ssh://git@github.com/acme/demo"), expected);
        assert_eq!(normalize_addr("https://github.com/acme/demo/"), expected);
    }

    #[test]
    fn repo_name_extracts_last_path_segment() {
        assert_eq!(
            repo_name_from_remote("https://github.com/acme/demo.git"),
            Some("demo".into())
        );
        assert_eq!(
            repo_name_from_remote("git@github.com:acme/demo.git"),
            Some("demo".into())
        );
        assert_eq!(
            repo_name_from_remote("https://github.com/acme/demo?x=1"),
            Some("demo".into())
        );
        assert_eq!(
            repo_name_from_remote("https://github.com/acme/demo/"),
            Some("demo".into())
        );
        assert_eq!(repo_name_from_remote("https://github.com/"), None);
    }

    #[test]
    fn group_by_remote_merges_same_source() {
        let repos = vec![
            repo(
                "a/demo",
                "demo",
                Some("https://token@github.com/acme/demo.git"),
                Some("main"),
            ),
            repo(
                "b/demo",
                "demo",
                Some("git@github.com:acme/demo.git"),
                Some("main"),
            ),
            repo(
                "c/other",
                "other",
                Some("https://github.com/acme/other.git"),
                Some("main"),
            ),
            repo("d/local", "local", None, Some("main")),
        ];
        let groups = group_by_remote(&repos);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].key, "github.com/acme/demo");
        assert_eq!(groups[0].repos.len(), 2);
        assert_eq!(groups[0].repos[0].path, PathBuf::from("a/demo"));
        assert_eq!(
            groups[0].repos[0].remote.as_deref(),
            Some("https://***@github.com/acme/demo.git")
        );
        assert_eq!(
            groups[0].remote_url.as_deref(),
            Some("git@github.com:acme/demo.git")
        );
        assert_eq!(groups.last().unwrap().remote_url, None);
    }

    #[test]
    fn group_by_name_merges_different_remotes() {
        let repos = vec![
            repo(
                "a/demo",
                "demo",
                Some("https://github.com/acme/demo.git"),
                Some("main"),
            ),
            repo(
                "b/demo",
                "demo",
                Some("https://github.com/other/demo.git"),
                Some("dev"),
            ),
            repo(
                "c/other",
                "other",
                Some("https://github.com/acme/other.git"),
                Some("main"),
            ),
        ];
        let groups = group_by_name(&repos);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].key, "demo");
        assert_eq!(groups[0].repos.len(), 2);
        assert_eq!(groups[0].remote_url, None);
        assert_eq!(groups[0].group_by, "name");
    }

    #[test]
    fn parse_args_supports_help_version_and_equals_syntax() {
        assert!(matches!(parse_args(&[]).unwrap(), ParseOutcome::Help));
        assert!(matches!(
            parse_args(&["--help".to_string()]).unwrap(),
            ParseOutcome::Help
        ));
        assert!(matches!(
            parse_args(&["-V".to_string()]).unwrap(),
            ParseOutcome::Version
        ));
        let ParseOutcome::Run(opts) = parse_args(&[
            "--format=json".to_string(),
            "--group-by=name".to_string(),
            "--json=out.json".to_string(),
            "--dirty".to_string(),
            ".".to_string(),
        ])
        .unwrap() else {
            panic!("expected run options");
        };
        assert_eq!(opts.format, OutputFormat::Json);
        assert_eq!(opts.group_by, GroupBy::Name);
        assert_eq!(opts.json_path.as_deref(), Some("out.json"));
        assert!(opts.check_dirty);
        assert_eq!(opts.roots, vec![".".to_string()]);
    }

    #[test]
    fn parse_args_rejects_unknown_flags_and_invalid_values() {
        assert!(parse_args(&["--nope".to_string()]).is_err());
        assert!(parse_args(&["--format".to_string(), "xml".to_string()]).is_err());
        assert!(parse_args(&["--group-by".to_string(), "x".to_string()]).is_err());
        assert!(parse_args(&["--json".to_string()]).is_err());
    }

    #[test]
    fn labels_for_invalid_and_tags() {
        assert_eq!(branch_label(&None, &BranchStatus::Invalid), "<异常>");
        assert_eq!(branch_label(&None, &BranchStatus::Detached), "<detached>");
        assert_eq!(tags_label(&[]), "—");
        assert_eq!(tags_label(&["v1".into(), "v2".into()]), "v1,v2");
        assert_eq!(dirty_label(None), "—");
        assert_eq!(dirty_label(Some(true)), "有改动");
        assert_eq!(dirty_label(Some(false)), "干净");
    }

    #[test]
    fn repo_name_falls_back_to_directory_for_no_remote() {
        let info = read_repo_info(Path::new("/nonexistent/path/demo"), false);
        assert_eq!(info.name, "demo");
        assert_eq!(info.status, BranchStatus::Invalid);
    }
}
