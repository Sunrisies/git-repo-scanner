use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputFormat {
    Table,
    Json,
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
    pub(crate) roots: Vec<String>,
    pub(crate) check_dirty: bool,
    pub(crate) json_path: Option<String>,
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
