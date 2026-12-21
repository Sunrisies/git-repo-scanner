// 程序流程编排：scan/find 执行、子命令分发、JSON/报告文件输出。

use crate::cli::{CommandKind, GroupBy, Options, OutputFormat, status_legend};
use crate::model::{FindResult, RepoInfo, branch_label};
use crate::remote::{normalize_addr, sanitize_remote_url};
use crate::report::{
    dirty_label, group_by_name, group_by_remote, markdown_report, print_table, short_head,
    tags_label,
};
use crate::scan::{
    discover_in_roots, git_worktree_dirty, read_repo_info, reset_skipped_dirs, skipped_dirs,
};
use rayon::prelude::*;
use std::fs;
use std::path::Path;
use std::time::Instant;

pub(crate) fn run(opts: Options) -> Result<(), String> {
    if let Some(addr) = &opts.find {
        return find_by_address(
            addr,
            &opts.roots,
            opts.format,
            opts.json_path.as_deref(),
            opts.report_path.as_deref(),
        );
    }
    match opts.command {
        CommandKind::Scan => run_scan(&opts),
        CommandKind::Compare => crate::compare::run(&opts),
        CommandKind::Doctor => crate::doctor::run(&opts),
        CommandKind::Size => crate::size::run(&opts),
        CommandKind::Languages => crate::languages::run(&opts),
        CommandKind::Missing => crate::missing::run(&opts),
    }
}

pub(crate) fn write_text_file(path: &str, content: &str) -> Result<(), String> {
    let p = Path::new(path);
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建目录 {}：{e}", parent.display()))?;
        }
    }
    let body = if content.ends_with('\n') {
        content.to_string()
    } else {
        format!("{content}\n")
    };
    fs::write(p, body).map_err(|e| format!("无法写入 {path}：{e}"))
}

pub(crate) fn write_json_file(path: &str, json: &str) -> Result<(), String> {
    write_text_file(path, json)
}

fn run_scan(opts: &Options) -> Result<(), String> {
    let t0 = Instant::now();
    reset_skipped_dirs();
    let repos = discover_in_roots(&opts.roots);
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

    if let Some(path) = opts.json_path.as_deref() {
        write_json_file(path, &json)?;
    } else if opts.format == OutputFormat::Table {
        let path = default_json_path(&opts.roots);
        write_json_file(&path, &json)?;
        println!("已写入 {path}");
    }
    if let Some(path) = opts.report_path.as_deref() {
        write_text_file(path, &markdown_report(&groups, opts.group_by))?;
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
            print_table(&groups, opts.group_by);
        }
    }
    Ok(())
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
    report_path: Option<&str>,
) -> Result<(), String> {
    let clean_addr = sanitize_remote_url(addr);
    let needle = normalize_addr(addr);
    reset_skipped_dirs();
    let repos = discover_in_roots(roots);
    let skipped = skipped_dirs();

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
    if let Some(path) = report_path {
        write_text_file(path, &render_find_markdown(&result))?;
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
    if let Some(path) = json_path {
        println!("已写入 {path}");
    }
    if let Some(path) = report_path {
        println!("已写入报告 {path}");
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

fn render_find_markdown(result: &FindResult) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner --find 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- 查询地址：`{}`\n- 扫描目录：{}\n- 本地副本：{} 个\n- 跳过目录：{}\n\n",
        env!("CARGO_PKG_VERSION"),
        result.address,
        result.roots.join("  "),
        result.count,
        result.skipped_dirs
    ));
    if result.repos.is_empty() {
        out.push_str("未找到匹配的本地副本。\n");
        return out;
    }
    out.push_str("| 仓库 | 形态 | 分支 | 状态 | 本地改动 | HEAD | Tags |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
    for r in &result.repos {
        out.push_str(&format!(
            "| {} | {:?} | {} | {} | {} | {} | {} |\n",
            r.path.display().to_string().replace('|', "\\|"),
            r.kind,
            branch_label(&r.branch, &r.status),
            r.status.label(),
            dirty_label(r.dirty),
            short_head(&r.head),
            tags_label(&r.tags)
        ));
    }
    out.push_str("\n> remote 地址中的凭据已脱敏为 `***`。\n");
    out
}
