// 扫描/查找命令编排与 JSON 文件输出。

use crate::cli::{GroupBy, Options, OutputFormat, status_legend};
use crate::model::{FindResult, RepoInfo, branch_label};
use crate::remote::{normalize_addr, sanitize_remote_url};
use crate::report::{
    dirty_label, group_by_name, group_by_remote, print_table, short_head, tags_label,
};
use crate::scan::{
    find_repos, git_worktree_dirty, read_repo_info, reset_skipped_dirs, skipped_dirs,
};
use rayon::prelude::*;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(crate) fn run(opts: Options) -> Result<(), String> {
    if let Some(addr) = &opts.find {
        return find_by_address(addr, &opts.roots, opts.format, opts.json_path.as_deref());
    }

    let t0 = Instant::now();
    reset_skipped_dirs();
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
    let skipped = skipped_dirs();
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

/// 查询某个 git 地址在本地有哪些副本：数量、分支、HEAD、标签、是否最新、是否有本地改动。
fn find_by_address(
    addr: &str,
    roots: &[String],
    format: OutputFormat,
    json_path: Option<&str>,
) -> Result<(), String> {
    let clean_addr = sanitize_remote_url(addr);
    let needle = normalize_addr(addr);
    reset_skipped_dirs();
    let per_root: Vec<Vec<PathBuf>> = roots
        .par_iter()
        .map(|r| find_repos(Path::new(r), OsStr::new(".git")))
        .collect();
    let mut repos = Vec::new();
    for r in per_root {
        repos.extend(r);
    }
    let skipped = skipped_dirs();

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
