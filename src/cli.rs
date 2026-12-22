use crate::filter::Filter;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputFormat {
    Table,
    Json,
    Csv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandKind {
    Scan,
    Compare,
    Doctor,
    Size,
    Languages,
    Missing,
}

impl CommandKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            CommandKind::Scan => "scan",
            CommandKind::Compare => "compare",
            CommandKind::Doctor => "doctor",
            CommandKind::Size => "size",
            CommandKind::Languages => "languages",
            CommandKind::Missing => "missing",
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
    pub(crate) github: Option<String>,
    pub(crate) languages_local: bool,
    pub(crate) languages_compare: bool,
    pub(crate) anonymous: bool,
    pub(crate) summary: bool,
    pub(crate) filter: Filter,
    pub(crate) csv_path: Option<String>,
}

impl Options {
    /// 是否需要校验扫描根目录：`languages --github <owner>`（不含 --compare）不扫描本地。
    pub(crate) fn needs_roots(&self) -> bool {
        !(self.command == CommandKind::Languages
            && self.github.is_some()
            && !self.languages_compare)
    }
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
        github: None,
        languages_local: false,
        languages_compare: false,
        anonymous: false,
        summary: false,
        filter: Filter::default(),
        csv_path: None,
    };
    let mut filter_values: Vec<String> = Vec::new();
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
            "--github" => {
                opts.github = Some(take_value(args, &mut i, "--github")?);
            }
            "--local" => {
                opts.languages_local = true;
                i += 1;
            }
            "--compare" => {
                opts.languages_compare = true;
                i += 1;
            }
            "--anonymous" => {
                opts.anonymous = true;
                i += 1;
            }
            "--summary" => {
                opts.summary = true;
                i += 1;
            }
            "--filter" => {
                filter_values.push(take_value(args, &mut i, "--filter")?);
            }
            "--csv" => {
                opts.csv_path = Some(take_value(args, &mut i, "--csv")?);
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
            s if s.starts_with("--github=") => {
                opts.github = Some(non_empty_value(s, "--github=", "--github")?);
                i += 1;
            }
            s if s.starts_with("--filter=") => {
                filter_values.push(non_empty_value(s, "--filter=", "--filter")?);
                i += 1;
            }
            s if s.starts_with("--csv=") => {
                opts.csv_path = Some(non_empty_value(s, "--csv=", "--csv")?);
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
                        "languages" => {
                            opts.command = CommandKind::Languages;
                            i += 1;
                            continue;
                        }
                        "missing" => {
                            opts.command = CommandKind::Missing;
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

    opts.filter = Filter::parse(&filter_values)?;
    validate_options(&opts)?;

    let github_only_languages =
        opts.command == CommandKind::Languages && opts.github.is_some() && !opts.languages_compare;
    if opts.roots.is_empty() && !github_only_languages {
        opts.roots.push(default_root());
    }
    Ok(ParseOutcome::Run(opts))
}

fn validate_owner(owner: &str) -> Result<(), String> {
    let owner = owner.trim();
    if owner.is_empty()
        || owner.len() > 100
        || owner.starts_with('-')
        || owner.contains('/')
        || owner
            .chars()
            .any(|c| c.is_whitespace() || !(c.is_ascii_alphanumeric() || c == '-'))
    {
        return Err(format!(
            "--github 需要合法的 GitHub 用户名或组织名（字母/数字/连字符），收到：{owner}"
        ));
    }
    Ok(())
}

fn validate_options(opts: &Options) -> Result<(), String> {
    if opts.find.is_some() && opts.command != CommandKind::Scan {
        return Err("--find 仅用于默认扫描命令（试试 --help）".into());
    }
    let new_commands = matches!(opts.command, CommandKind::Languages | CommandKind::Missing);
    if opts.format == OutputFormat::Csv && !new_commands {
        return Err("--format csv 仅支持 languages / missing 命令（试试 --help）".into());
    }
    if opts.github.is_some() && !new_commands {
        return Err("--github 仅用于 languages / missing 命令（试试 --help）".into());
    }
    if opts.languages_local && opts.command != CommandKind::Languages {
        return Err("--local 仅用于 languages 命令（试试 --help）".into());
    }
    if opts.languages_compare && opts.command != CommandKind::Languages {
        return Err("--compare 仅用于 languages 命令（试试 --help）".into());
    }
    if opts.anonymous {
        if !new_commands {
            return Err("--anonymous 仅用于 languages / missing 命令（试试 --help）".into());
        }
        if opts.command == CommandKind::Languages && opts.languages_local {
            return Err(
                "--anonymous 仅用于 GitHub 查询，不能与 --local 同时使用（试试 --help）".into(),
            );
        }
    }
    if (opts.summary || opts.csv_path.is_some() || !opts.filter.is_empty()) && !new_commands {
        return Err(
            "--summary / --filter / --csv 仅支持 languages / missing 命令（试试 --help）".into(),
        );
    }
    if opts.command == CommandKind::Languages {
        if opts.languages_local && opts.languages_compare {
            return Err("languages 的 --local 与 --compare 不能同时使用（试试 --help）".into());
        }
        if opts.languages_compare {
            match opts.github.as_deref() {
                Some(owner) => validate_owner(owner)?,
                None => {
                    return Err(
                        "languages --compare 需要同时指定 --github <owner>（试试 --help）".into(),
                    );
                }
            }
        } else if let Some(owner) = opts.github.as_deref() {
            if opts.languages_local {
                return Err(
                    "languages 的 --local 与 --github 不能同时使用；对比请用 --compare --github <owner>（试试 --help）"
                        .into(),
                );
            }
            validate_owner(owner)?;
        } else if !opts.languages_local {
            return Err(
                "languages 需要指定 --github <owner> 或 --local（或 --compare --github <owner>）（试试 --help）"
                    .into(),
            );
        }
    }
    if opts.command == CommandKind::Missing {
        match opts.github.as_deref() {
            Some(owner) => validate_owner(owner)?,
            None => return Err("missing 需要指定 --github <owner>（试试 --help）".into()),
        }
    }
    Ok(())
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
        "csv" => Ok(OutputFormat::Csv),
        _ => Err(format!(
            "不支持的输出格式：{v}（可选 table / json / csv，csv 仅 languages/missing，试试 --help）"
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
    println!(
        "  git-repo-scanner languages --github <owner> [--anonymous]  获取 owner 仓库的语言字节/占比（已认证 GraphQL；无凭据/--anonymous 用匿名 REST 公开查询；只读、不克隆）"
    );
    println!(
        "  git-repo-scanner languages --local [根目录]...   离线本地逐仓库按 HEAD 文件扩展名统计语言（注明口径差异）"
    );
    println!(
        "  git-repo-scanner languages --compare --github <owner> [--anonymous] [根目录]...  本地与远端语言/分支/同步/修改状态对比"
    );
    println!(
        "  git-repo-scanner missing --github <owner> [--anonymous] [根目录]...  识别 owner 范围内尚未在本地克隆的仓库（保留多副本）"
    );
    println!("  git-repo-scanner --find <地址> [扫描目录]...     查询某仓库在本地有哪些副本\n");
    println!("通用选项：");
    println!(
        "  [扫描根目录]          可传多个（如 D:\\project C:\\），默认当前目录（可用 SEARCH_ROOT 覆盖）"
    );
    println!(
        "  --format <table|json|csv> 输出格式：table（默认，终端表格）、json（打印脱敏 JSON）或 csv（仅 languages/missing）"
    );
    println!(
        "  --json <路径>         将脱敏 JSON 写入指定文件（表格扫描默认 repos-<目录名>.json）"
    );
    println!("  --report <路径>       导出脱敏 Markdown 报告（自动创建父目录）");
    println!("  --dirty               扫描模式：检查所有有效仓库工作区未提交改动");
    println!("  --group-by <remote|name> 扫描分组：remote（默认同源）或 name（同名）");
    println!("  --find <地址>         按同源地址宽松匹配本地副本（凭据/协议/大小写/.git 忽略）");
    println!(
        "  --github <owner>      GitHub 用户名或组织名（languages / missing 使用；只读 API 查询）"
    );
    println!(
        "  --anonymous           强制匿名 REST 公开仓库查询：不读取/不发送任何凭据、不调用 gh（仅公开仓库）"
    );
    println!("  --local               languages：离线本地逐仓库统计（按扩展名映射，非 Linguist）");
    println!("  --compare             languages：本地与 GitHub 远端匹配对比（需配合 --github）");
    println!("  --summary             仅输出汇总（不输出逐仓库明细；表格/JSON/CSV 均适用）");
    println!(
        "  --filter <条件>       过滤输出（可重复/逗号分隔，AND）：name= / lang= / top= / visibility=public|private / fork= / archived= / empty= / dirty= / state= / sync= / missing=；裸词按 name 子串"
    );
    println!("  --csv <路径>          将 CSV 写入指定文件（--format csv 则打印到 stdout）");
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
    println!("  SEARCH_ROOT     默认扫描根目录（优先级高于当前目录）");
    println!(
        "  GITHUB_TOKEN    GitHub 只读 token（优先；有凭据时 languages --github/--compare、missing 使用已认证 GraphQL，可访问私有仓库）"
    );
    println!(
        "  GH_TOKEN        同上（备用；环境变量均未设置时尝试 gh auth token；都没有则自动匿名 REST 公开查询）"
    );
    println!(
        "  GIT_REPO_SCANNER_CACHE_DIR  匿名 REST 缓存目录（默认用户缓存目录；匿名缓存与认证数据隔离，仅存公开仓库数据）\n"
    );
    println!("示例：");
    println!("  git-repo-scanner .");
    println!("  git-repo-scanner --dirty --format json --group-by name .");
    println!("  git-repo-scanner compare --report compare.md ~/project");
    println!("  git-repo-scanner doctor --dirty --format json .");
    println!("  git-repo-scanner size --report size.md .");
    println!("  git-repo-scanner --find github.com/foo/bar D:/project");
    println!("  git-repo-scanner languages --github Sunrisies --summary");
    println!(
        "  git-repo-scanner languages --github Sunrisies --filter lang=rust --format csv --csv langs.csv"
    );
    println!(
        "  git-repo-scanner languages --github octocat --anonymous --summary   # 无凭据/不发送凭据的公开查询"
    );
    println!("  git-repo-scanner languages --local --report local-langs.md .");
    println!("  git-repo-scanner languages --compare --github Sunrisies --format json ~/project");
    println!(
        "  git-repo-scanner missing --github Sunrisies --filter visibility=private ~/project\n"
    );
    println!("状态符号：{}\n", status_legend());
    println!(
        "注意：除 languages --github/--compare、missing 只读调用 GitHub API 外，其余命令默认离线；所有命令只读、不自动 fetch/clone/清理。"
    );
    println!(
        "      GitHub 查询：有凭据时用已认证 GraphQL（无效凭据会明确报错，不回退匿名）；无凭据自动匿名 REST 公开查询，--anonymous 强制不读取/不发送凭据且不调用 gh；限流会给出重置/重试时间，匿名查询保留部分结果并缓存续查（匿名缓存隔离，不泄露私库数据）。"
    );
    println!(
        "      remote 地址与 GitHub 错误信息中的凭据自动脱敏为 ***，不上传本地源码或私有数据。"
    );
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

    #[test]
    fn parse_args_supports_languages_and_missing_modes() {
        let ParseOutcome::Run(opts) = parse_args(&[
            "languages".to_string(),
            "--github".to_string(),
            "Sunrisies".to_string(),
            "--summary".to_string(),
            "--filter=lang=rust,visibility=public".to_string(),
            "--format".to_string(),
            "csv".to_string(),
            "--csv=out.csv".to_string(),
        ])
        .unwrap() else {
            panic!("expected run options");
        };
        assert_eq!(opts.command, CommandKind::Languages);
        assert_eq!(opts.github.as_deref(), Some("Sunrisies"));
        assert!(opts.summary);
        assert_eq!(opts.format, OutputFormat::Csv);
        assert_eq!(opts.csv_path.as_deref(), Some("out.csv"));
        assert!(!opts.needs_roots());
        assert!(opts.roots.is_empty());
        assert!(!opts.filter.is_empty());

        let ParseOutcome::Run(opts2) = parse_args(&[
            "languages".to_string(),
            "--local".to_string(),
            ".".to_string(),
        ])
        .unwrap() else {
            panic!("expected run options");
        };
        assert!(opts2.languages_local);
        assert!(opts2.needs_roots());

        let ParseOutcome::Run(opts3) = parse_args(&[
            "missing".to_string(),
            "--github=Sunrisies".to_string(),
            "--anonymous".to_string(),
            ".".to_string(),
        ])
        .unwrap() else {
            panic!("expected run options");
        };
        assert_eq!(opts3.command, CommandKind::Missing);
        assert!(opts3.anonymous);

        let ParseOutcome::Run(opts4) = parse_args(&[
            "languages".to_string(),
            "--github".to_string(),
            "octocat".to_string(),
            "--anonymous".to_string(),
        ])
        .unwrap() else {
            panic!("expected run options");
        };
        assert!(opts4.anonymous);
        assert!(!opts4.needs_roots());
    }

    #[test]
    fn parse_args_validates_new_command_combinations() {
        assert!(parse_args(&["languages".to_string()]).is_err());
        assert!(
            parse_args(&[
                "languages".to_string(),
                "--local".to_string(),
                "--github".to_string(),
                "Sunrisies".to_string()
            ])
            .is_err()
        );
        assert!(parse_args(&["languages".to_string(), "--compare".to_string()]).is_err());
        assert!(
            parse_args(&[
                "languages".to_string(),
                "--compare".to_string(),
                "--github".to_string(),
                "Sunrisies".to_string(),
                "--local".to_string()
            ])
            .is_err()
        );
        assert!(parse_args(&["missing".to_string()]).is_err());
        assert!(
            parse_args(&[
                "missing".to_string(),
                "--github".to_string(),
                "bad/owner".to_string()
            ])
            .is_err()
        );
        assert!(
            parse_args(&[
                "--github".to_string(),
                "Sunrisies".to_string(),
                ".".to_string()
            ])
            .is_err()
        );
        assert!(
            parse_args(&[
                "languages".to_string(),
                "--local".to_string(),
                "--filter".to_string(),
                "nope=1".to_string()
            ])
            .is_err()
        );
        assert!(parse_args(&["--summary".to_string(), ".".to_string()]).is_err());
        assert!(parse_args(&["--format".to_string(), "csv".to_string(), ".".to_string()]).is_err());
        assert!(
            parse_args(&[
                "compare".to_string(),
                "--local".to_string(),
                ".".to_string()
            ])
            .is_err()
        );
        assert!(parse_args(&["--anonymous".to_string(), ".".to_string()]).is_err());
        assert!(
            parse_args(&[
                "languages".to_string(),
                "--local".to_string(),
                "--anonymous".to_string(),
                ".".to_string()
            ])
            .is_err()
        );
    }
}
