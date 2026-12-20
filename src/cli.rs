use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputFormat {
    Table,
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandKind {
    Scan,
    Compare,
    Doctor,
    Size,
}

impl CommandKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            CommandKind::Scan => "scan",
            CommandKind::Compare => "compare",
            CommandKind::Doctor => "doctor",
            CommandKind::Size => "size",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GroupBy {
    Remote,
    Name,
}

impl GroupBy {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            GroupBy::Remote => "remote",
            GroupBy::Name => "name",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Options {
    pub(crate) command: CommandKind,
    pub(crate) roots: Vec<String>,
    pub(crate) check_dirty: bool,
    pub(crate) json_path: Option<String>,
    pub(crate) report_path: Option<String>,
    pub(crate) format: OutputFormat,
    pub(crate) group_by: GroupBy,
    pub(crate) find: Option<String>,
}

pub(crate) enum ParseOutcome {
    Run(Options),
    Help,
    Version,
}

pub(crate) fn parse_args(args: &[String]) -> Result<ParseOutcome, String> {
    // 无参数或显式帮助：显示中文帮助
    if args.is_empty() {
        return Ok(ParseOutcome::Help);
    }

    let mut opts = Options {
        command: CommandKind::Scan,
        roots: Vec::new(),
        check_dirty: false,
        json_path: None,
        report_path: None,
        format: OutputFormat::Table,
        group_by: GroupBy::Remote,
        find: None,
    };
    let mut i = 0;
    let mut positional_only = false;
    let mut command_decided = false;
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
            "--report" => {
                opts.report_path = Some(take_value(args, &mut i, "--report")?);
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
            s if s.starts_with("--report=") => {
                opts.report_path = Some(non_empty_value(s, "--report=", "--report")?);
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
                if !command_decided && opts.roots.is_empty() {
                    command_decided = true;
                    match a.as_str() {
                        "scan" => {
                            i += 1;
                            continue;
                        }
                        "compare" => {
                            opts.command = CommandKind::Compare;
                            i += 1;
                            continue;
                        }
                        "doctor" => {
                            opts.command = CommandKind::Doctor;
                            i += 1;
                            continue;
                        }
                        "size" => {
                            opts.command = CommandKind::Size;
                            i += 1;
                            continue;
                        }
                        _ => {}
                    }
                }
                opts.roots.push(a.clone());
                i += 1;
            }
        }
    }

    if opts.roots.is_empty() {
        opts.roots.push(default_root());
    }
    if opts.find.is_some() && opts.command != CommandKind::Scan {
        return Err("--find 仅用于默认扫描命令（试试 --help）".into());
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

pub(crate) fn validate_roots(roots: &[String]) -> Result<(), String> {
    for r in roots {
        if !Path::new(r).is_dir() {
            return Err(format!("目录不存在：{r}（试试 --help）"));
        }
    }
    Ok(())
}

/// 默认扫描根目录：优先 SEARCH_ROOT 环境变量，否则用当前工作目录（跨平台）。
pub(crate) fn default_root() -> String {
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

pub(crate) fn print_version() {
    println!("git-repo-scanner {}", env!("CARGO_PKG_VERSION"));
}

/// 打印中文帮助信息
pub(crate) fn print_help() {
    println!("git-repo-scanner — 只读扫描/对比/体检/空间统计本地 Git 仓库\n");
    println!("用法：");
    println!(
        "  git-repo-scanner [scan] [选项] [扫描根目录]...   扫描并按同源/同名分组输出表格/JSON"
    );
    println!(
        "  git-repo-scanner compare [选项] [根目录]...      按真实同源与提交图比较本地仓库与上游"
    );
    println!(
        "  git-repo-scanner doctor [选项] [根目录]...       保守评估数据丢失风险（只读，绝不清理）"
    );
    println!(
        "  git-repo-scanner size [选项] [根目录]...         统计磁盘占用、去重共享/硬链接与可释放估算"
    );
    println!("  git-repo-scanner --find <地址> [扫描目录]...     查询某仓库在本地有哪些副本\n");
    println!("通用选项：");
    println!(
        "  [扫描根目录]          可传多个（如 D:\\project C:\\），默认当前目录（可用 SEARCH_ROOT 覆盖）"
    );
    println!(
        "  --format <table|json> 输出格式：table（默认，终端表格）或 json（打印脱敏 JSON 到 stdout）"
    );
    println!(
        "  --json <路径>         将脱敏 JSON 写入指定文件（表格扫描默认 repos-<目录名>.json）"
    );
    println!("  --report <路径>       导出脱敏 Markdown 报告（自动创建父目录）");
    println!("  --dirty               扫描模式：检查所有有效仓库工作区未提交改动");
    println!("  --group-by <remote|name> 扫描分组：remote（默认同源）或 name（同名）");
    println!("  --find <地址>         按同源地址宽松匹配本地副本（凭据/协议/大小写/.git 忽略）");
    println!("  --version, -V         显示版本号");
    println!("  --help, -h            显示本帮助\n");
    println!("命令说明：");
    println!(
        "  compare  输出每仓库与真实同源上游的关系：same（相同）/ahead（领先）/behind（落后）/"
    );
    println!(
        "           diverged（分叉）/unknown（未知），并检测未推送提交、独有本地分支、上游缺失/过期、"
    );
    println!(
        "           浅克隆与同源副本对象未共享；默认离线，仅使用本地已有对象与 remote-tracking 引用。"
    );
    println!(
        "  doctor   只读检查暂存/未暂存/未跟踪/忽略文件、stash、独有提交、子模块、共享 worktree 等，"
    );
    println!(
        "           保守给出 low/medium/high/unknown 风险；证据不足标 unknown；不执行任何清理。"
    );
    println!(
        "  size     统计磁盘占用：去重共享 git 存储与硬链接，给出同源低风险副本的可释放空间保守估算。"
    );
    println!("  scan     原有扫描功能：分支/Diff/HEAD/Tags/工作区改动，同源或同名分组。\n");
    println!("环境变量：");
    println!("  SEARCH_ROOT     默认扫描根目录（优先级高于当前目录）\n");
    println!("示例：");
    println!("  git-repo-scanner .");
    println!("  git-repo-scanner --dirty --format json --group-by name .");
    println!("  git-repo-scanner compare --report compare.md ~/project");
    println!("  git-repo-scanner doctor --dirty --format json .");
    println!("  git-repo-scanner size --report size.md .");
    println!("  git-repo-scanner --find github.com/foo/bar D:/project\n");
    println!("状态符号：{}\n", status_legend());
    println!("注意：所有命令默认只读、离线、不自动 fetch；remote 地址中的凭据自动脱敏为 ***。");
}

/// 各状态的中文含义（供 find 说明复用）
pub(crate) fn status_legend() -> String {
    "✓ 同步=与线上一致  ↑=领先未push  ↓=落后需pull  ⊘=线上无此分支  ◦=无法比较  ✗=读取失败".into()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
