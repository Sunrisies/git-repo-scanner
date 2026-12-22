// languages 命令：GitHub 远端语言统计、离线本地语言统计，以及本地与远端对比。

use crate::app::{write_json_file, write_text_file};
use crate::cli::{CommandKind, Options, OutputFormat};
use crate::filter::{FilterContext, context_for_remote};
use crate::gitcmd;
use crate::github::{
    CacheInfo, GitHubRepo, LanguageShare, OwnerFetch, RateLimit, build_language_shares, fetch_owner,
};
use crate::model::BranchStatus;
use crate::output::{
    format_bytes, format_percent, language_share_label, md_cell, print_grid, visibility_label,
};
use crate::remote::{normalize_addr, sanitize_remote_url};
use crate::scan::{
    RepoDetails, discover_in_roots, git_worktree_dirty, read_ref_commit, read_repo_details,
    ref_exists, reset_skipped_dirs, skipped_dirs, upstream_config,
};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

// ---------- 本地语言识别（离线、按扩展名/文件名） ----------

/// 按路径扩展名/特殊文件名映射到语言名称；无法识别归为 `Other`。
/// 该映射用于离线本地统计，口径与 GitHub Linguist 不同（不做 vendored/生成文件/内容识别）。
pub(crate) fn detect_language(path: &str) -> &'static str {
    let normalized = path.replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or("");
    let lower = base.to_ascii_lowercase();
    match lower.as_str() {
        "dockerfile" | "containerfile" => return "Dockerfile",
        "makefile" | "gnumakefile" | "bsdmakefile" => return "Makefile",
        "cmakelists.txt" => return "CMake",
        "cargo.toml" | "cargo.lock" => return "TOML",
        "gemfile" | "gemfile.lock" | "rakefile" | "podfile" => return "Ruby",
        "go.mod" | "go.sum" => return "Go",
        "package.json" | "package-lock.json" | "composer.json" | "tsconfig.json" => return "JSON",
        "requirements.txt" => return "Other",
        ".bashrc" | ".bash_profile" | ".zshrc" | ".profile" => return "Shell",
        ".gitignore" | ".gitattributes" | ".dockerignore" | ".editorconfig" => return "Other",
        "license" | "licence" | "readme" | "notice" => return "Other",
        _ => {}
    }
    let ext = match lower.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext,
        _ => "",
    };
    match ext {
        "rs" => "Rust",
        "py" | "pyi" | "pyw" => "Python",
        "js" | "mjs" | "cjs" | "jsx" => "JavaScript",
        "ts" | "mts" | "cts" | "tsx" => "TypeScript",
        "go" => "Go",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "c" => "C",
        "h" => "C",
        "cc" | "cpp" | "cxx" | "c++" | "hpp" | "hh" | "hxx" => "C++",
        "cs" => "C#",
        "rb" => "Ruby",
        "php" => "PHP",
        "swift" => "Swift",
        "m" | "mm" => "Objective-C",
        "scala" | "sc" => "Scala",
        "hs" | "lhs" => "Haskell",
        "ml" | "mli" => "OCaml",
        "ex" | "exs" => "Elixir",
        "erl" | "hrl" => "Erlang",
        "clj" | "cljs" | "cljc" => "Clojure",
        "lua" => "Lua",
        "pl" | "pm" => "Perl",
        "r" | "rmd" => "R",
        "jl" => "Julia",
        "dart" => "Dart",
        "zig" => "Zig",
        "nim" => "Nim",
        "groovy" | "gradle" => "Groovy",
        "sh" | "bash" | "zsh" | "ksh" | "fish" => "Shell",
        "ps1" | "psm1" | "psd1" => "PowerShell",
        "bat" | "cmd" => "Batchfile",
        "html" | "htm" | "xhtml" => "HTML",
        "css" => "CSS",
        "scss" => "SCSS",
        "sass" => "Sass",
        "less" => "Less",
        "vue" => "Vue",
        "svelte" => "Svelte",
        "astro" => "Astro",
        "ejs" => "EJS",
        "hbs" | "handlebars" => "Handlebars",
        "xml" | "xsd" | "xsl" => "XML",
        "svg" => "SVG",
        "json" | "jsonc" => "JSON",
        "yaml" | "yml" => "YAML",
        "toml" => "TOML",
        "ini" | "cfg" | "conf" => "INI",
        "md" | "markdown" | "mdx" => "Markdown",
        "rst" => "reStructuredText",
        "tex" | "sty" | "cls" => "TeX",
        "sql" => "SQL",
        "graphql" | "gql" => "GraphQL",
        "proto" => "Protocol Buffer",
        "tf" | "tfvars" | "hcl" => "HCL",
        "nix" => "Nix",
        "cmake" => "CMake",
        "mk" | "mak" => "Makefile",
        "ipynb" => "Jupyter Notebook",
        "asm" | "s" => "Assembly",
        "f" | "f90" | "f95" | "f03" => "Fortran",
        "vb" => "Visual Basic .NET",
        "fs" | "fsx" | "fsi" => "F#",
        "elm" => "Elm",
        "sol" => "Solidity",
        "vhdl" => "VHDL",
        "sv" | "svh" => "SystemVerilog",
        "tcl" => "Tcl",
        "awk" => "Awk",
        "dockerfile" => "Dockerfile",
        "diff" | "patch" => "Diff",
        "txt" | "text" | "log" => "Text",
        "csv" | "tsv" => "CSV",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "pdf" | "zip" | "gz" | "tar"
        | "exe" | "dll" | "so" | "dylib" | "wasm" | "bin" => "Other",
        _ => "Other",
    }
}

/// 解析 `git ls-tree -r -l -z HEAD`：返回 (路径, blob 字节数) 列表（忽略子模块 commit）。
pub(crate) fn parse_ls_tree(output: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for entry in output.split('\0') {
        if entry.is_empty() {
            continue;
        }
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let fields: Vec<&str> = meta.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        if fields[1] != "blob" {
            continue;
        }
        let Ok(size) = fields[3].parse::<u64>() else {
            continue;
        };
        out.push((path.to_string(), size));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LocalState {
    Ok,
    Empty,
    Invalid,
    Unknown,
}

impl LocalState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            LocalState::Ok => "ok",
            LocalState::Empty => "empty",
            LocalState::Invalid => "invalid",
            LocalState::Unknown => "unknown",
        }
    }
}

fn compute_local_languages(details: &RepoDetails) -> (LocalState, Vec<LanguageShare>, u64) {
    if details.info.status == BranchStatus::Invalid {
        return (LocalState::Invalid, Vec::new(), 0);
    }
    if details.info.head.is_none() {
        return (LocalState::Empty, Vec::new(), 0);
    }
    let Some(out) = gitcmd::output(&details.info.path, &["ls-tree", "-r", "-l", "-z", "HEAD"])
    else {
        return (LocalState::Unknown, Vec::new(), 0);
    };
    if !out.status.success() {
        return (LocalState::Unknown, Vec::new(), 0);
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let files = parse_ls_tree(&text);
    let entries: Vec<(String, Option<String>, u64)> = files
        .into_iter()
        .map(|(path, size)| (detect_language(&path).to_string(), None, size))
        .collect();
    let total: u64 = entries.iter().map(|e| e.2).sum();
    let languages = build_language_shares(entries, total);
    (LocalState::Ok, languages, total)
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LocalRepoLanguages {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) branch: Option<String>,
    pub(crate) head: Option<String>,
    pub(crate) remote: Option<String>,
    pub(crate) state: LocalState,
    pub(crate) dirty: Option<bool>,
    pub(crate) total_bytes: u64,
    pub(crate) languages: Vec<LanguageShare>,
}

fn local_repo_languages(details: &RepoDetails, dirty: Option<bool>) -> LocalRepoLanguages {
    let (state, languages, total_bytes) = compute_local_languages(details);
    let remote = details.info.remote.as_deref().map(sanitize_remote_url);
    LocalRepoLanguages {
        path: details.info.path.clone(),
        name: details.info.name.clone(),
        branch: details.info.branch.clone(),
        head: details.info.head.clone(),
        remote,
        state,
        dirty,
        total_bytes,
        languages,
    }
}

// ---------- 汇总结构 ----------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LanguageAggregate {
    pub(crate) name: String,
    pub(crate) bytes: u64,
    pub(crate) percent: f64,
    pub(crate) repos_count: usize,
    pub(crate) top_repos_count: usize,
}

fn aggregate_languages(
    items: &[(&[LanguageShare], Option<&str>)],
) -> (u64, Vec<LanguageAggregate>) {
    let mut map: BTreeMap<String, (u64, usize, usize)> = BTreeMap::new();
    let mut total = 0u64;
    for (langs, top) in items {
        for l in langs.iter() {
            let e = map.entry(l.name.clone()).or_insert((0, 0, 0));
            e.0 = e.0.saturating_add(l.bytes);
            e.1 += 1;
            total = total.saturating_add(l.bytes);
            if let Some(t) = top {
                if *t == l.name.as_str() {
                    e.2 += 1;
                }
            }
        }
    }
    let mut rows: Vec<LanguageAggregate> = map
        .into_iter()
        .map(|(name, (bytes, repos_count, top_repos_count))| {
            let percent = if total > 0 {
                ((bytes as f64 * 100.0 / total as f64) * 100.0).round() / 100.0
            } else {
                0.0
            };
            LanguageAggregate {
                name,
                bytes,
                percent,
                repos_count,
                top_repos_count,
            }
        })
        .collect();
    rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    (total, rows)
}

#[derive(Debug, Default, Serialize)]
struct LanguageSummary {
    repos_total: usize,
    public_repos: usize,
    private_repos: usize,
    forks: usize,
    archived: usize,
    empty_repos: usize,
    total_bytes: u64,
    languages_total: usize,
    languages: Vec<LanguageAggregate>,
}

fn summarize_github_repos(repos: &[GitHubRepo]) -> LanguageSummary {
    let mut summary = LanguageSummary {
        repos_total: repos.len(),
        ..LanguageSummary::default()
    };
    let mut items: Vec<(&[LanguageShare], Option<&str>)> = Vec::new();
    for r in repos {
        if r.is_private {
            summary.private_repos += 1;
        } else {
            summary.public_repos += 1;
        }
        if r.is_fork {
            summary.forks += 1;
        }
        if r.is_archived {
            summary.archived += 1;
        }
        if r.is_empty {
            summary.empty_repos += 1;
        }
        items.push((&r.languages, r.top_language.as_deref()));
    }
    let (total, rows) = aggregate_languages(&items);
    summary.total_bytes = total;
    summary.languages_total = rows.len();
    summary.languages = rows;
    summary
}

#[derive(Debug, Default, Serialize)]
struct LocalLanguageSummary {
    repos_total: usize,
    ok_repos: usize,
    empty_repos: usize,
    invalid_repos: usize,
    unknown_repos: usize,
    total_bytes: u64,
    languages_total: usize,
    languages: Vec<LanguageAggregate>,
}

fn summarize_local_repos(repos: &[LocalRepoLanguages]) -> LocalLanguageSummary {
    let mut summary = LocalLanguageSummary {
        repos_total: repos.len(),
        ..LocalLanguageSummary::default()
    };
    let mut items: Vec<(&[LanguageShare], Option<&str>)> = Vec::new();
    for r in repos {
        match r.state {
            LocalState::Ok => summary.ok_repos += 1,
            LocalState::Empty => summary.empty_repos += 1,
            LocalState::Invalid => summary.invalid_repos += 1,
            LocalState::Unknown => summary.unknown_repos += 1,
        }
        let top = r.languages.first().map(|l| l.name.as_str());
        items.push((&r.languages, top));
    }
    let (total, rows) = aggregate_languages(&items);
    summary.total_bytes = total;
    summary.languages_total = rows.len();
    summary.languages = rows;
    summary
}

// ---------- GitHub 模式 ----------

#[derive(Debug, Serialize)]
struct LanguagesGitHubReport {
    command: &'static str,
    mode: &'static str,
    version: &'static str,
    owner: String,
    owner_type: String,
    token_source: &'static str,
    api: &'static str,
    anonymous: bool,
    public_only: bool,
    fetched_repos: usize,
    filtered_repos: usize,
    pages_fetched: usize,
    total_count: Option<u64>,
    filter: Vec<String>,
    summary_only: bool,
    partial: bool,
    list_complete: bool,
    incomplete_repos: usize,
    unfinished_repos: Vec<String>,
    cache: Option<CacheInfo>,
    rate_limit: Option<RateLimit>,
    warnings: Vec<String>,
    summary: LanguageSummary,
    repos: Vec<GitHubRepo>,
    limitations: Vec<String>,
}

fn api_label(api: &str, anonymous: bool) -> &'static str {
    match (api, anonymous) {
        ("rest", true) => "REST 匿名公开",
        ("rest", false) => "REST",
        (_, true) => "匿名",
        _ => "GraphQL 已认证",
    }
}

fn partial_notice(fetched: &OwnerFetch) -> Option<String> {
    if !fetched.partial {
        return None;
    }
    let list_note = if fetched.list_complete {
        "仓库列表完整".to_string()
    } else {
        "仓库列表未完整".to_string()
    };
    Some(format!(
        "部分结果：未完成仓库语言查询 {} 个（{}；共 {} 个仓库）；重新运行将匿名缓存续查（若为匿名 REST）",
        fetched.incomplete_repos,
        list_note,
        fetched.repos.len()
    ))
}

fn github_limitations(fetched: &OwnerFetch) -> Vec<String> {
    let mut out = vec![
        "GitHub 语言字节/占比来自 GitHub Linguist 统计（GraphQL languages 或 REST languages），通常忽略 vendored/生成文件与二进制内容，与本地扩展名统计口径不同。"
            .to_string(),
        if fetched.anonymous {
            "匿名 REST 模式只查询公开仓库：不读取、不发送任何凭据，也不调用 gh；私有仓库不会出现在结果、缓存或报告中。"
                .to_string()
        } else {
            "空仓库（isEmpty=true）没有语言数据，不计入字节；私有仓库仅在使用具备 repo 权限的凭据时可访问。"
                .to_string()
        },
        "只读获取，不克隆仓库、不上传任何本地源码；凭据仅用于 Authorization 头（匿名模式无 Authorization 头），不写入任何输出（错误信息统一脱敏）。"
            .to_string(),
        "`--filter` 只过滤展示与汇总范围，不会减少已分页获取的全部仓库；`--summary` 仅输出汇总。"
            .to_string(),
        if fetched.anonymous {
            "匿名 REST 配额较低（通常 60 次/小时），仓库列表与每仓库 languages 各占请求；限流会给出重置/重试时间，保留部分结果并缓存续查（匿名缓存与认证数据隔离，仅存公开仓库数据）。REST 仓库对象不含默认分支提交 OID，compare 的同步状态可能为 unknown；空仓以 size==0 且 languages 为空判断。"
                .to_string()
        } else {
            "GitHub GraphQL 存在配额限流（错误信息会注明主配额/次级限流与重置时间）；已认证 GraphQL 结果不缓存，数据以查询时为准。"
                .to_string()
        },
    ];
    if fetched.anonymous {
        out.push(
            "匿名 REST 部分结果：若限流/错误导致部分仓库语言未完成，`partial=true`、`incomplete_repos` 与 `unfinished_repos` 给出未完成数量与仓库；重跑会从匿名缓存续查（默认保留 24 小时，可用 GIT_REPO_SCANNER_CACHE_DIR 指定目录）。"
                .to_string(),
        );
    }
    out
}

fn run_github(opts: &Options, owner: &str) -> Result<(), String> {
    let fetched = fetch_owner(owner, opts.anonymous)?;
    let filter = opts.filter.clone();
    let filtered: Vec<GitHubRepo> = fetched
        .repos
        .iter()
        .filter(|r| filter.matches(&context_for_remote(r, None)))
        .cloned()
        .collect();
    let summary = summarize_github_repos(&filtered);
    let report = LanguagesGitHubReport {
        command: CommandKind::Languages.as_str(),
        mode: "github",
        version: env!("CARGO_PKG_VERSION"),
        owner: fetched.owner.clone(),
        owner_type: fetched.owner_type.clone(),
        token_source: fetched.token_source,
        api: fetched.api,
        anonymous: fetched.anonymous,
        public_only: fetched.public_only,
        fetched_repos: fetched.repos.len(),
        filtered_repos: filtered.len(),
        pages_fetched: fetched.pages_fetched,
        total_count: fetched.total_count,
        filter: filter.raw().to_vec(),
        summary_only: opts.summary,
        partial: fetched.partial,
        list_complete: fetched.list_complete,
        incomplete_repos: fetched.incomplete_repos,
        unfinished_repos: fetched.unfinished_repos.clone(),
        cache: fetched.cache.clone(),
        rate_limit: fetched.rate_limit.clone(),
        warnings: fetched.warnings.clone(),
        summary,
        repos: if opts.summary {
            Vec::new()
        } else {
            filtered.clone()
        },
        limitations: github_limitations(&fetched),
    };
    if let Some(note) = partial_notice(&fetched) {
        eprintln!("提示：{note}");
    }
    let json =
        serde_json::to_string_pretty(&report).map_err(|e| format!("JSON 序列化失败：{e}"))?;
    let csv = if opts.summary {
        github_summary_csv(&report.summary)
    } else {
        github_detail_csv(&filtered)
    };
    let markdown = render_github_markdown(&report, &filtered);
    emit_exports(opts, &json, &csv, &markdown)?;
    match opts.format {
        OutputFormat::Json => println!("{json}"),
        OutputFormat::Csv => print!("{csv}"),
        OutputFormat::Table => print_github_table(&report),
    }
    Ok(())
}

fn github_detail_csv(repos: &[GitHubRepo]) -> String {
    let mut rows: Vec<Vec<String>> = vec![
        [
            "repo",
            "url",
            "visibility",
            "fork",
            "archived",
            "empty",
            "default_branch",
            "language",
            "bytes",
            "percent",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    ];
    for r in repos {
        let base = |lang: &str, bytes: &str, percent: &str| {
            vec![
                r.name_with_owner.clone(),
                r.url.clone(),
                visibility_label(r.is_private).to_string(),
                r.is_fork.to_string(),
                r.is_archived.to_string(),
                r.is_empty.to_string(),
                r.default_branch.clone().unwrap_or_default(),
                lang.to_string(),
                bytes.to_string(),
                percent.to_string(),
            ]
        };
        if r.languages.is_empty() {
            rows.push(base("", "0", "0.00"));
        } else {
            for l in &r.languages {
                rows.push(base(
                    &l.name,
                    &l.bytes.to_string(),
                    &format_percent(l.percent, 2),
                ));
            }
        }
    }
    crate::output::csv_document(&rows)
}

fn github_summary_csv(summary: &LanguageSummary) -> String {
    let mut rows: Vec<Vec<String>> = vec![vec![
        "language".into(),
        "bytes".into(),
        "percent".into(),
        "repos_count".into(),
        "top_repos_count".into(),
    ]];
    for l in &summary.languages {
        rows.push(vec![
            l.name.clone(),
            l.bytes.to_string(),
            format_percent(l.percent, 2),
            l.repos_count.to_string(),
            l.top_repos_count.to_string(),
        ]);
    }
    crate::output::csv_document(&rows)
}

fn print_language_aggregates(languages: &[LanguageAggregate]) {
    if languages.is_empty() {
        println!("（没有语言数据）");
        return;
    }
    let headers = ["Language", "Bytes", "Percent", "Repos", "Top"];
    let rows: Vec<Vec<String>> = languages
        .iter()
        .map(|l| {
            vec![
                l.name.clone(),
                format_bytes(l.bytes),
                format_percent(l.percent, 1),
                l.repos_count.to_string(),
                l.top_repos_count.to_string(),
            ]
        })
        .collect();
    print_grid(&headers, &rows);
}

fn print_github_table(report: &LanguagesGitHubReport) {
    println!(
        "GitHub 语言统计（owner：{}，类型：{}，接口：{}，凭据来源：{}）",
        report.owner,
        report.owner_type,
        api_label(report.api, report.anonymous),
        report.token_source
    );
    println!(
        "仓库：{} {} 个，筛选后 {} 个（公开 {} / 私有 {}；fork {} / 归档 {} / 空仓 {}）",
        if report.public_only {
            "公开"
        } else {
            "可访问"
        },
        report.fetched_repos,
        report.filtered_repos,
        report.summary.public_repos,
        report.summary.private_repos,
        report.summary.forks,
        report.summary.archived,
        report.summary.empty_repos
    );
    if report.partial {
        println!(
            "结果状态：部分结果（未完成仓库 {} 个；仓库列表{}）",
            report.incomplete_repos,
            if report.list_complete {
                "完整"
            } else {
                "未完整"
            }
        );
        if !report.unfinished_repos.is_empty() {
            println!("未完成仓库：{}", report.unfinished_repos.join("、"));
        }
    }
    if let Some(cache) = &report.cache {
        println!(
            "匿名缓存：命中 {}，续查仓库 {} 个，仓库列表续查 {}，本次已保存 {}",
            cache.hit, cache.resumed_repos, cache.resumed_repo_list, cache.saved
        );
    }
    println!(
        "总字节：{}（{} 种语言；分页 {} 页）",
        format_bytes(report.summary.total_bytes),
        report.summary.languages_total,
        report.pages_fetched
    );
    if !report.filter.is_empty() {
        println!("过滤条件：{}", report.filter.join("  "));
    }
    if let Some(rl) = &report.rate_limit {
        println!(
            "API 配额：remaining {}/{}，cost {}，重置 {}",
            rl.remaining,
            rl.limit,
            rl.cost,
            rl.reset_at.as_deref().unwrap_or("未知")
        );
    }
    for w in &report.warnings {
        println!("提示：{w}");
    }
    println!();

    if report.summary_only {
        println!("语言汇总（按字节降序）：");
        print_language_aggregates(&report.summary.languages);
    } else {
        if report.repos.is_empty() {
            println!("没有匹配的仓库。");
        } else {
            let headers = ["仓库", "可见性", "标记", "字节", "语言占比"];
            let mut rows: Vec<Vec<String>> = Vec::new();
            for r in &report.repos {
                let mut flags: Vec<&str> = Vec::new();
                if r.is_fork {
                    flags.push("fork");
                }
                if r.is_archived {
                    flags.push("archived");
                }
                if r.is_empty {
                    flags.push("empty");
                }
                let flag_label = if flags.is_empty() {
                    "—".to_string()
                } else {
                    flags.join(",")
                };
                rows.push(vec![
                    r.name_with_owner.clone(),
                    visibility_label(r.is_private).to_string(),
                    flag_label,
                    format_bytes(r.total_bytes),
                    language_share_label(&r.languages, 6),
                ]);
            }
            print_grid(&headers, &rows);
        }
        println!();
        println!("按语言汇总：");
        print_language_aggregates(&report.summary.languages);
    }
    println!("\n口径与限制：");
    for l in &report.limitations {
        println!("  - {l}");
    }
}

fn render_github_markdown(report: &LanguagesGitHubReport, repos: &[GitHubRepo]) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner languages --github 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- owner：`{}`（{}）\n- 接口：{}（匿名：{}，仅公开：{}）\n- 凭据来源：`{}`\n- 仓库：获取 {} 个，筛选后 {} 个（公开 {} / 私有 {} / fork {} / 归档 {} / 空仓 {}）\n- 结果状态：{}（未完成仓库 {} 个；仓库列表{}）\n- 总字节：{}（{} 种语言）\n- 过滤：{}\n\n",
        report.version,
        report.owner,
        report.owner_type,
        api_label(report.api, report.anonymous),
        report.anonymous,
        report.public_only,
        report.token_source,
        report.fetched_repos,
        report.filtered_repos,
        report.summary.public_repos,
        report.summary.private_repos,
        report.summary.forks,
        report.summary.archived,
        report.summary.empty_repos,
        if report.partial { "部分结果" } else { "完整" },
        report.incomplete_repos,
        if report.list_complete { "完整" } else { "未完整" },
        format_bytes(report.summary.total_bytes),
        report.summary.languages_total,
        if report.filter.is_empty() { "无".to_string() } else { report.filter.join("  ") }
    ));
    if !report.unfinished_repos.is_empty() {
        out.push_str(&format!(
            "- 未完成仓库：{}\n",
            report.unfinished_repos.join("、")
        ));
    }
    if let Some(cache) = &report.cache {
        out.push_str(&format!(
            "- 匿名缓存：命中 {}，续查仓库 {} 个，仓库列表续查 {}，本次已保存 {}\n",
            cache.hit, cache.resumed_repos, cache.resumed_repo_list, cache.saved
        ));
    }
    out.push('\n');
    if !report.summary_only {
        out.push_str("## 仓库明细\n\n");
        out.push_str("| 仓库 | 可见性 | 标记 | 默认分支 | 字节 | 语言占比 |\n| --- | --- | --- | --- | --- | --- |\n");
        for r in repos {
            let mut flags: Vec<&str> = Vec::new();
            if r.is_fork {
                flags.push("fork");
            }
            if r.is_archived {
                flags.push("archived");
            }
            if r.is_empty {
                flags.push("empty");
            }
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                md_cell(&r.name_with_owner),
                visibility_label(r.is_private),
                if flags.is_empty() {
                    "—".into()
                } else {
                    flags.join(",")
                },
                md_cell(r.default_branch.as_deref().unwrap_or("—")),
                format_bytes(r.total_bytes),
                md_cell(&language_share_label(&r.languages, 6))
            ));
        }
        out.push('\n');
    }
    out.push_str("## 语言汇总\n\n| 语言 | 字节 | 占比 | 仓库数 | 主语言仓库数 |\n| --- | --- | --- | --- | --- |\n");
    for l in &report.summary.languages {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            md_cell(&l.name),
            format_bytes(l.bytes),
            format_percent(l.percent, 2),
            l.repos_count,
            l.top_repos_count
        ));
    }
    out.push_str("\n## 口径与限制\n\n");
    for l in &report.limitations {
        out.push_str(&format!("- {l}\n"));
    }
    out
}

// ---------- 本地模式 ----------

#[derive(Debug, Serialize)]
struct LanguagesLocalReport {
    command: &'static str,
    mode: &'static str,
    version: &'static str,
    offline: bool,
    roots: Vec<String>,
    skipped_dirs: usize,
    check_dirty: bool,
    filter: Vec<String>,
    summary_only: bool,
    summary: LocalLanguageSummary,
    repos: Vec<LocalRepoLanguages>,
    limitations: Vec<String>,
}

const LOCAL_LIMITATIONS: [&str; 4] = [
    "本地统计离线只读：对每个仓库读取 HEAD 提交的树（git ls-tree -r -l HEAD），按文件路径扩展名/文件名映射语言，统计 git blob 字节。",
    "与 GitHub Linguist 口径不同：本地不做 vendored/生成文件/文档排除，不做内容级语言识别与二进制判断；未跟踪/未提交改动不计入（统计基数为 HEAD 树），未知类型归为 Other。",
    "没有提交的空仓库或读取失败仓库标为 empty/invalid/unknown，字节为 0；裸仓/worktree/子模块按各自 HEAD 树统计。",
    "--dirty 只控制是否额外检查工作区未提交改动，不影响语言统计基数；不修改被扫描仓库、不联网。",
];

fn run_local(opts: &Options) -> Result<(), String> {
    reset_skipped_dirs();
    let paths = discover_in_roots(&opts.roots);
    let skipped = skipped_dirs();
    let mut details: Vec<RepoDetails> = paths
        .par_iter()
        .map(|p| read_repo_details(p, opts.check_dirty))
        .collect();
    details.sort_by(|a, b| a.info.path.cmp(&b.info.path));

    let mut repos: Vec<LocalRepoLanguages> = details
        .par_iter()
        .map(|d| local_repo_languages(d, d.info.dirty))
        .collect();

    if !opts.filter.is_empty() {
        repos.retain(|r| {
            // name 包含路径、仓库名与脱敏 remote，便于 --filter name= 使用
            let ctx = FilterContext {
                name: format!(
                    "{} {} {}",
                    r.path.display(),
                    r.name,
                    r.remote.as_deref().unwrap_or("")
                ),
                languages: r.languages.iter().map(|l| l.name.as_str()).collect(),
                top_language: r.languages.first().map(|l| l.name.as_str()),
                is_private: None,
                is_fork: None,
                is_archived: None,
                is_empty: Some(r.state == LocalState::Empty),
                dirty: r.dirty,
                state: Some(r.state.as_str()),
                sync: None,
                missing: None,
            };
            opts.filter.matches(&ctx)
        });
    }

    let summary = summarize_local_repos(&repos);
    let report = LanguagesLocalReport {
        command: CommandKind::Languages.as_str(),
        mode: "local",
        version: env!("CARGO_PKG_VERSION"),
        offline: true,
        roots: opts.roots.clone(),
        skipped_dirs: skipped,
        check_dirty: opts.check_dirty,
        filter: opts.filter.raw().to_vec(),
        summary_only: opts.summary,
        summary,
        repos: if opts.summary {
            Vec::new()
        } else {
            repos.clone()
        },
        limitations: LOCAL_LIMITATIONS.iter().map(|s| s.to_string()).collect(),
    };
    let json =
        serde_json::to_string_pretty(&report).map_err(|e| format!("JSON 序列化失败：{e}"))?;
    let csv = if opts.summary {
        local_summary_csv(&report.summary)
    } else {
        local_detail_csv(&repos)
    };
    let markdown = render_local_markdown(&report, &repos);
    emit_exports(opts, &json, &csv, &markdown)?;
    match opts.format {
        OutputFormat::Json => println!("{json}"),
        OutputFormat::Csv => print!("{csv}"),
        OutputFormat::Table => print_local_table(&report),
    }
    Ok(())
}

fn local_detail_csv(repos: &[LocalRepoLanguages]) -> String {
    let mut rows: Vec<Vec<String>> = vec![
        [
            "path", "name", "branch", "state", "dirty", "language", "bytes", "percent",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
    ];
    for r in repos {
        let dirty = match r.dirty {
            Some(true) => "dirty",
            Some(false) => "clean",
            None => "unknown",
        };
        let base = |lang: &str, bytes: &str, percent: &str| {
            vec![
                r.path.display().to_string(),
                r.name.clone(),
                r.branch.clone().unwrap_or_default(),
                r.state.as_str().to_string(),
                dirty.to_string(),
                lang.to_string(),
                bytes.to_string(),
                percent.to_string(),
            ]
        };
        if r.languages.is_empty() {
            rows.push(base("", "0", "0.00"));
        } else {
            for l in &r.languages {
                rows.push(base(
                    &l.name,
                    &l.bytes.to_string(),
                    &format_percent(l.percent, 2),
                ));
            }
        }
    }
    crate::output::csv_document(&rows)
}

fn local_summary_csv(summary: &LocalLanguageSummary) -> String {
    let mut rows: Vec<Vec<String>> = vec![vec![
        "language".into(),
        "bytes".into(),
        "percent".into(),
        "repos_count".into(),
        "top_repos_count".into(),
    ]];
    for l in &summary.languages {
        rows.push(vec![
            l.name.clone(),
            l.bytes.to_string(),
            format_percent(l.percent, 2),
            l.repos_count.to_string(),
            l.top_repos_count.to_string(),
        ]);
    }
    crate::output::csv_document(&rows)
}

fn dirty_text(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "有改动",
        Some(false) => "干净",
        None => "未知",
    }
}

fn print_local_table(report: &LanguagesLocalReport) {
    println!("本地语言统计（离线；口径：HEAD 树 git blob 字节按扩展名映射，非 GitHub Linguist）");
    println!("扫描目录：{}", report.roots.join("  "));
    println!(
        "仓库：{} 个（ok {} / empty {} / invalid {} / unknown {}），跳过目录 {} 个",
        report.summary.repos_total,
        report.summary.ok_repos,
        report.summary.empty_repos,
        report.summary.invalid_repos,
        report.summary.unknown_repos,
        report.skipped_dirs
    );
    println!(
        "总字节：{}（{} 种语言）{}",
        format_bytes(report.summary.total_bytes),
        report.summary.languages_total,
        if report.check_dirty {
            "；已检查工作区改动（--dirty）"
        } else {
            ""
        }
    );
    if !report.filter.is_empty() {
        println!("过滤条件：{}", report.filter.join("  "));
    }
    println!();

    if report.summary_only {
        println!("语言汇总（按字节降序）：");
        print_language_aggregates(&report.summary.languages);
    } else {
        if report.repos.is_empty() {
            println!("没有匹配的仓库。");
        } else {
            let headers = ["路径", "分支", "状态", "改动", "字节", "语言占比"];
            let rows: Vec<Vec<String>> = report
                .repos
                .iter()
                .map(|r| {
                    vec![
                        r.path.display().to_string(),
                        r.branch.clone().unwrap_or_else(|| "<detached>".into()),
                        r.state.as_str().to_string(),
                        dirty_text(r.dirty).to_string(),
                        format_bytes(r.total_bytes),
                        language_share_label(&r.languages, 5),
                    ]
                })
                .collect();
            print_grid(&headers, &rows);
        }
        println!();
        println!("按语言汇总：");
        print_language_aggregates(&report.summary.languages);
    }
    println!("\n口径与限制：");
    for l in &report.limitations {
        println!("  - {l}");
    }
}

fn render_local_markdown(report: &LanguagesLocalReport, repos: &[LocalRepoLanguages]) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner languages --local 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- 扫描目录：{}\n- 仓库：{} 个（ok {} / empty {} / invalid {} / unknown {}），跳过目录 {}\n- 总字节：{}（{} 种语言）\n- 过滤：{}\n\n",
        report.version,
        report.roots.join("  "),
        report.summary.repos_total,
        report.summary.ok_repos,
        report.summary.empty_repos,
        report.summary.invalid_repos,
        report.summary.unknown_repos,
        report.skipped_dirs,
        format_bytes(report.summary.total_bytes),
        report.summary.languages_total,
        if report.filter.is_empty() { "无".to_string() } else { report.filter.join("  ") }
    ));
    if !report.summary_only {
        out.push_str("## 仓库明细\n\n| 路径 | 分支 | 状态 | 改动 | 字节 | 语言占比 |\n| --- | --- | --- | --- | --- | --- |\n");
        for r in repos {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                md_cell(&r.path.display().to_string()),
                md_cell(r.branch.as_deref().unwrap_or("<detached>")),
                r.state.as_str(),
                dirty_text(r.dirty),
                format_bytes(r.total_bytes),
                md_cell(&language_share_label(&r.languages, 5))
            ));
        }
        out.push('\n');
    }
    out.push_str("## 语言汇总\n\n| 语言 | 字节 | 占比 | 仓库数 | 主语言仓库数 |\n| --- | --- | --- | --- | --- |\n");
    for l in &report.summary.languages {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            md_cell(&l.name),
            format_bytes(l.bytes),
            format_percent(l.percent, 2),
            l.repos_count,
            l.top_repos_count
        ));
    }
    out.push_str("\n## 口径与限制\n\n");
    for l in &report.limitations {
        out.push_str(&format!("- {l}\n"));
    }
    out
}

// ---------- 对比模式 ----------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LanguageDiff {
    pub(crate) name: String,
    pub(crate) local_bytes: u64,
    pub(crate) remote_bytes: u64,
    pub(crate) local_percent: f64,
    pub(crate) remote_percent: f64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CompareLanguageRow {
    pub(crate) path: PathBuf,
    pub(crate) local_name: String,
    pub(crate) local_remote: Option<String>,
    pub(crate) matched: bool,
    pub(crate) match_key: Option<String>,
    pub(crate) remote_name_with_owner: Option<String>,
    pub(crate) remote_url: Option<String>,
    pub(crate) remote_ssh_url: Option<String>,
    pub(crate) is_private: Option<bool>,
    pub(crate) local_state: LocalState,
    pub(crate) remote_state: Option<&'static str>,
    pub(crate) local_branch: Option<String>,
    pub(crate) remote_default_branch: Option<String>,
    pub(crate) branch_state: &'static str,
    pub(crate) sync: &'static str,
    pub(crate) sync_detail: String,
    pub(crate) dirty: Option<bool>,
    pub(crate) local_total_bytes: u64,
    pub(crate) remote_total_bytes: Option<u64>,
    pub(crate) local_top_language: Option<String>,
    pub(crate) remote_top_language: Option<String>,
    pub(crate) top_language_match: Option<bool>,
    pub(crate) languages_match: Option<bool>,
    pub(crate) local_languages: Vec<LanguageShare>,
    pub(crate) remote_languages: Option<Vec<LanguageShare>>,
    pub(crate) language_diff: Vec<LanguageDiff>,
    pub(crate) notes: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct SyncCounts {
    pub(crate) synced: usize,
    pub(crate) ahead: usize,
    pub(crate) behind: usize,
    pub(crate) diverged: usize,
    pub(crate) unknown: usize,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct DirtyCounts {
    pub(crate) clean: usize,
    pub(crate) dirty: usize,
    pub(crate) unknown: usize,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct MatchCounts {
    pub(crate) same: usize,
    pub(crate) different: usize,
    pub(crate) unknown: usize,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct CompareLanguageSummary {
    pub(crate) local_repos: usize,
    pub(crate) matched: usize,
    pub(crate) unmatched: usize,
    pub(crate) remote_only: usize,
    pub(crate) sync: SyncCounts,
    pub(crate) dirty: DirtyCounts,
    pub(crate) branch: MatchCounts,
    pub(crate) top_language: MatchCounts,
    pub(crate) language_set: MatchCounts,
}

#[derive(Debug, Serialize)]
struct LanguagesCompareReport {
    command: &'static str,
    mode: &'static str,
    version: &'static str,
    owner: String,
    owner_type: String,
    token_source: &'static str,
    api: &'static str,
    anonymous: bool,
    public_only: bool,
    roots: Vec<String>,
    skipped_dirs: usize,
    fetched_repos: usize,
    filtered_local_repos: usize,
    filter: Vec<String>,
    summary_only: bool,
    partial: bool,
    list_complete: bool,
    incomplete_repos: usize,
    unfinished_repos: Vec<String>,
    cache: Option<CacheInfo>,
    rate_limit: Option<RateLimit>,
    warnings: Vec<String>,
    summary: CompareLanguageSummary,
    local_repos: Vec<CompareLanguageRow>,
    remote_only: Vec<GitHubRepo>,
    limitations: Vec<String>,
}

fn compare_limitations(fetched: &OwnerFetch) -> Vec<String> {
    let mut out = vec![
        "语言对比：本地为扩展名映射的 HEAD 树 blob 字节，远端为 GitHub Linguist 统计（GraphQL 或 REST languages），两者口径不同，百分比/语言集合差异仅供参考。"
            .to_string(),
        "同步状态仅在本地当前分支等于远端默认分支、且本地 remote-tracking 引用存在并与远端默认分支当前提交一致时可判定；缺少引用、本地缓存与远端不一致、分支不同或无法读取时一律标 unknown（不自动 fetch）。"
            .to_string(),
        "修改状态来自 `git status --porcelain`（含未跟踪文件）；裸仓库或无法读取时标 unknown。"
            .to_string(),
        "匹配使用规范化完整远端地址（忽略协议、凭据、大小写与尾部 .git）；同一远端的多份本地副本分别保留，不合并。"
            .to_string(),
        if fetched.anonymous {
            "匿名 REST 模式只匹配 owner 的公开仓库（不读取/不发送凭据、不调用 gh，不包含私有仓库）；REST 仓库对象不含默认分支提交 OID，同步状态可能为 unknown。"
                .to_string()
        } else {
            "远端仓库来自指定 owner 下当前凭据可访问的公开/私有仓库；未匹配到 GitHub 远端的本地仓库与远端未克隆仓库分别列出。"
                .to_string()
        },
    ];
    if fetched.partial {
        out.push(
            "远端查询为部分结果：未完成语言数据的仓库不会给出语言集合/差异结论（保持 unknown），详见 partial、incomplete_repos 与 unfinished_repos；匿名 REST 重跑将缓存续查。"
                .to_string(),
        );
    }
    if fetched.anonymous {
        out.push(
            "匿名 REST 缓存仅存公开仓库数据并与已认证数据隔离；限流时保留部分结果并给出重置/重试时间。"
                .to_string(),
        );
    }
    out
}

fn compute_branch_sync(
    details: &RepoDetails,
    remote: &GitHubRepo,
) -> (&'static str, &'static str, String) {
    let local_branch = details.info.branch.as_deref();
    let remote_branch = remote.default_branch.as_deref();
    let branch_state = match (local_branch, remote_branch) {
        (Some(lb), Some(db)) if lb == db => "same",
        (Some(_), Some(_)) => "different",
        _ => "unknown",
    };
    if branch_state == "unknown" {
        let detail = if remote.is_empty || remote_branch.is_none() {
            "远端为空仓库或没有默认分支，无法判断".to_string()
        } else {
            "本地 HEAD 为 detached 或无法读取分支，无法判断".to_string()
        };
        return (branch_state, "unknown", detail);
    }
    if branch_state == "different" {
        let detail = format!(
            "本地分支 {} 与远端默认分支 {} 不同，未比较同步状态",
            local_branch.unwrap_or("?"),
            remote_branch.unwrap_or("?")
        );
        return (branch_state, "unknown", detail);
    }
    let Some(lb) = local_branch else {
        return (branch_state, "unknown", "本地分支无法读取".to_string());
    };
    let upstream_ref = upstream_config(&details.common_dir, lb)
        .map(|u| u.tracking_ref)
        .filter(|r| ref_exists(&details.git_dir, &details.common_dir, r))
        .unwrap_or_else(|| format!("refs/remotes/origin/{lb}"));
    if !ref_exists(&details.git_dir, &details.common_dir, &upstream_ref) {
        return (
            branch_state,
            "unknown",
            format!("缺少本地远端跟踪引用 {upstream_ref}（未 fetch），无法判断"),
        );
    }
    let Some(tracking_oid) = read_ref_commit(&details.git_dir, &details.common_dir, &upstream_ref)
    else {
        return (
            branch_state,
            "unknown",
            format!("无法读取本地远端跟踪引用 {upstream_ref}"),
        );
    };
    let Some(remote_oid) = remote.default_branch_oid.as_deref() else {
        return (
            branch_state,
            "unknown",
            "远端默认分支提交未知，无法判断".to_string(),
        );
    };
    if !tracking_oid.eq_ignore_ascii_case(remote_oid) {
        return (
            branch_state,
            "unknown",
            "本地远端跟踪引用与远端默认分支当前提交不一致（可能未 fetch），无法判断".to_string(),
        );
    }
    let Some(head) = details.info.head.as_deref() else {
        return (branch_state, "unknown", "本地 HEAD 无法读取".to_string());
    };
    if head.eq_ignore_ascii_case(&tracking_oid) {
        return (
            branch_state,
            "synced",
            "本地 HEAD 与远端默认分支一致（基于本地跟踪引用）".to_string(),
        );
    }
    match ahead_behind(&details.info.path, &upstream_ref) {
        Some((0, 0)) => (
            branch_state,
            "synced",
            "本地 HEAD 与远端默认分支一致".to_string(),
        ),
        Some((ahead, 0)) => (
            branch_state,
            "ahead",
            format!("本地领先远端默认分支 {ahead} 个提交（未 push）"),
        ),
        Some((0, behind)) => (
            branch_state,
            "behind",
            format!("本地落后远端默认分支 {behind} 个提交"),
        ),
        Some((ahead, behind)) => (
            branch_state,
            "diverged",
            format!("本地与远端默认分支分叉：领先 {ahead} / 落后 {behind}"),
        ),
        None => (
            branch_state,
            "unknown",
            "无法计算 ahead/behind（浅克隆或对象缺失），标为未知".to_string(),
        ),
    }
}

fn ahead_behind(dir: &Path, tracking_ref: &str) -> Option<(u32, u32)> {
    let out = gitcmd::stdout(
        dir,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("HEAD...{tracking_ref}"),
        ],
    )?;
    let mut it = out.split_whitespace();
    let ahead: u32 = it.next()?.parse().ok()?;
    let behind: u32 = it.next()?.parse().ok()?;
    Some((ahead, behind))
}

fn build_language_diff(local: &[LanguageShare], remote: &[LanguageShare]) -> Vec<LanguageDiff> {
    let mut names: BTreeMap<String, (u64, f64, u64, f64)> = BTreeMap::new();
    for l in local {
        let e = names.entry(l.name.clone()).or_insert((0, 0.0, 0, 0.0));
        e.0 = l.bytes;
        e.1 = l.percent;
    }
    for l in remote {
        let e = names.entry(l.name.clone()).or_insert((0, 0.0, 0, 0.0));
        e.2 = l.bytes;
        e.3 = l.percent;
    }
    let mut diffs: Vec<LanguageDiff> = names
        .into_iter()
        .map(|(name, (lb, lp, rb, rp))| LanguageDiff {
            name,
            local_bytes: lb,
            remote_bytes: rb,
            local_percent: lp,
            remote_percent: rp,
        })
        .collect();
    diffs.sort_by(|a, b| {
        let ma = a.local_bytes.max(a.remote_bytes);
        let mb = b.local_bytes.max(b.remote_bytes);
        mb.cmp(&ma).then_with(|| a.name.cmp(&b.name))
    });
    diffs
}

fn build_compare_row(
    details: &RepoDetails,
    local: &LocalRepoLanguages,
    remote: Option<&GitHubRepo>,
    dirty: Option<bool>,
) -> CompareLanguageRow {
    let local_top = local.languages.first().map(|l| l.name.clone());
    let remote_langs = remote.map(|r| r.languages.clone());
    let remote_top = remote.and_then(|r| r.top_language.clone());
    let remote_complete = remote.map(|r| r.languages_complete).unwrap_or(false);
    let languages_match = remote.and_then(|r| {
        if !remote_complete {
            return None;
        }
        let mut local_set: Vec<String> = local.languages.iter().map(|l| l.name.clone()).collect();
        let mut remote_set: Vec<String> = r.languages.iter().map(|l| l.name.clone()).collect();
        local_set.sort();
        remote_set.sort();
        Some(local_set == remote_set)
    });
    let top_language_match = match (&local_top, &remote_top, remote_complete) {
        (Some(a), Some(b), true) => Some(a == b),
        _ => None,
    };
    let language_diff = match remote {
        Some(r) if remote_complete => build_language_diff(&local.languages, &r.languages),
        _ => Vec::new(),
    };
    let mut notes: Vec<String> = Vec::new();
    let (branch_state, sync, sync_detail) = match remote {
        Some(r) => {
            let (b, s, d) = compute_branch_sync(details, r);
            (b, s, d)
        }
        None => {
            if details.info.status == BranchStatus::Invalid {
                notes.push("本地仓库无法读取（.git 异常）".to_string());
            } else if details.info.remote.is_none() {
                notes.push("本地仓库没有配置 remote，无法匹配远端".to_string());
            } else {
                notes.push("本地 remote 未匹配到该 owner 下的 GitHub 仓库".to_string());
            }
            (
                "unknown",
                "unknown",
                "未匹配到 GitHub 远端仓库，无法判断".to_string(),
            )
        }
    };
    if let Some(r) = remote {
        if r.is_empty && r.languages_complete {
            notes.push("远端为空仓库（无任何提交/语言）".to_string());
        }
        if !r.languages_complete {
            notes.push("远端语言数据未完成（部分结果/限流），未与本地比较语言".to_string());
        }
    }
    if local.state == LocalState::Empty {
        notes.push("本地仓库为空（无提交）".to_string());
    }
    if local.state == LocalState::Unknown {
        notes.push("本地语言统计失败（无法读取 HEAD 树）".to_string());
    }
    CompareLanguageRow {
        path: local.path.clone(),
        local_name: local.name.clone(),
        local_remote: local.remote.clone(),
        matched: remote.is_some(),
        match_key: details
            .info
            .remote
            .as_deref()
            .map(normalize_addr)
            .filter(|k| !k.is_empty()),
        remote_name_with_owner: remote.map(|r| r.name_with_owner.clone()),
        remote_url: remote.map(|r| r.url.clone()),
        remote_ssh_url: remote.and_then(|r| r.ssh_url.clone()),
        is_private: remote.map(|r| r.is_private),
        local_state: local.state,
        remote_state: remote.map(|r| {
            if r.is_empty {
                "empty"
            } else if !r.languages_complete {
                "incomplete"
            } else {
                "ok"
            }
        }),
        local_branch: local.branch.clone(),
        remote_default_branch: remote.and_then(|r| r.default_branch.clone()),
        branch_state,
        sync,
        sync_detail,
        dirty,
        local_total_bytes: local.total_bytes,
        remote_total_bytes: remote.map(|r| r.total_bytes),
        local_top_language: local_top,
        remote_top_language: remote_top,
        top_language_match,
        languages_match,
        local_languages: local.languages.clone(),
        remote_languages: remote_langs,
        language_diff,
        notes,
    }
}

fn compare_filter_ctx<'a>(
    row: &'a CompareLanguageRow,
    remote: Option<&'a GitHubRepo>,
) -> FilterContext<'a> {
    let mut langs: Vec<&'a str> = row
        .local_languages
        .iter()
        .map(|l| l.name.as_str())
        .collect();
    if let Some(r) = remote {
        for l in &r.languages {
            if !langs.contains(&l.name.as_str()) {
                langs.push(l.name.as_str());
            }
        }
    }
    let name = match &row.remote_name_with_owner {
        Some(r) => format!("{} {} {}", row.path.display(), row.local_name, r),
        None => format!(
            "{} {} {}",
            row.path.display(),
            row.local_name,
            row.local_remote.as_deref().unwrap_or("")
        ),
    };
    FilterContext {
        name,
        languages: langs,
        top_language: row
            .remote_top_language
            .as_deref()
            .or(row.local_top_language.as_deref()),
        is_private: remote.map(|r| r.is_private),
        is_fork: remote.map(|r| r.is_fork),
        is_archived: remote.map(|r| r.is_archived),
        is_empty: remote.map(|r| r.is_empty),
        dirty: row.dirty,
        state: Some(row.local_state.as_str()),
        sync: Some(row.sync),
        missing: None,
    }
}

fn run_compare(opts: &Options, owner: &str) -> Result<(), String> {
    let fetched = fetch_owner(owner, opts.anonymous)?;
    reset_skipped_dirs();
    let paths = discover_in_roots(&opts.roots);
    let skipped = skipped_dirs();
    let mut details: Vec<RepoDetails> = paths
        .par_iter()
        .map(|p| read_repo_details(p, false))
        .collect();
    details.sort_by(|a, b| a.info.path.cmp(&b.info.path));

    let remote_map: HashMap<String, usize> = fetched
        .repos
        .iter()
        .enumerate()
        .map(|(i, r)| (r.normalized_key(), i))
        .collect();

    let mut rows: Vec<CompareLanguageRow> = details
        .par_iter()
        .map(|d| {
            let dirty = if d.info.status != BranchStatus::Invalid && d.worktree_root.is_some() {
                git_worktree_dirty(&d.info.path)
            } else {
                None
            };
            let local = local_repo_languages(d, dirty);
            let key = d.info.remote.as_deref().map(normalize_addr);
            let remote = key
                .as_deref()
                .and_then(|k| remote_map.get(k))
                .map(|i| &fetched.repos[*i]);
            build_compare_row(d, &local, remote, dirty)
        })
        .collect();

    let matched_keys: HashSet<String> = rows
        .iter()
        .filter(|r| r.matched)
        .filter_map(|r| r.match_key.clone())
        .collect();
    let mut remote_only: Vec<GitHubRepo> = fetched
        .repos
        .iter()
        .filter(|r| !matched_keys.contains(&r.normalized_key()))
        .cloned()
        .collect();

    if !opts.filter.is_empty() {
        let filter = &opts.filter;
        rows.retain(|row| {
            let remote = row
                .match_key
                .as_deref()
                .and_then(|k| remote_map.get(k))
                .map(|i| &fetched.repos[*i]);
            filter.matches(&compare_filter_ctx(row, remote))
        });
        remote_only.retain(|r| filter.matches(&context_for_remote(r, None)));
    }

    let mut summary = CompareLanguageSummary::default();
    for row in &rows {
        summary.local_repos += 1;
        if row.matched {
            summary.matched += 1;
        } else {
            summary.unmatched += 1;
        }
        match row.sync {
            "synced" => summary.sync.synced += 1,
            "ahead" => summary.sync.ahead += 1,
            "behind" => summary.sync.behind += 1,
            "diverged" => summary.sync.diverged += 1,
            _ => summary.sync.unknown += 1,
        }
        match row.dirty {
            Some(true) => summary.dirty.dirty += 1,
            Some(false) => summary.dirty.clean += 1,
            None => summary.dirty.unknown += 1,
        }
        match row.branch_state {
            "same" => summary.branch.same += 1,
            "different" => summary.branch.different += 1,
            _ => summary.branch.unknown += 1,
        }
        match row.top_language_match {
            Some(true) => summary.top_language.same += 1,
            Some(false) => summary.top_language.different += 1,
            None => summary.top_language.unknown += 1,
        }
        match row.languages_match {
            Some(true) => summary.language_set.same += 1,
            Some(false) => summary.language_set.different += 1,
            None => summary.language_set.unknown += 1,
        }
    }
    summary.remote_only = remote_only.len();

    let report = LanguagesCompareReport {
        command: CommandKind::Languages.as_str(),
        mode: "compare",
        version: env!("CARGO_PKG_VERSION"),
        owner: fetched.owner.clone(),
        owner_type: fetched.owner_type.clone(),
        token_source: fetched.token_source,
        api: fetched.api,
        anonymous: fetched.anonymous,
        public_only: fetched.public_only,
        roots: opts.roots.clone(),
        skipped_dirs: skipped,
        fetched_repos: fetched.repos.len(),
        filtered_local_repos: rows.len(),
        filter: opts.filter.raw().to_vec(),
        summary_only: opts.summary,
        partial: fetched.partial,
        list_complete: fetched.list_complete,
        incomplete_repos: fetched.incomplete_repos,
        unfinished_repos: fetched.unfinished_repos.clone(),
        cache: fetched.cache.clone(),
        rate_limit: fetched.rate_limit.clone(),
        warnings: fetched.warnings.clone(),
        summary,
        local_repos: if opts.summary {
            Vec::new()
        } else {
            rows.clone()
        },
        remote_only: if opts.summary {
            Vec::new()
        } else {
            remote_only.clone()
        },
        limitations: compare_limitations(&fetched),
    };
    if let Some(note) = partial_notice(&fetched) {
        eprintln!("提示：{note}");
    }
    let json =
        serde_json::to_string_pretty(&report).map_err(|e| format!("JSON 序列化失败：{e}"))?;
    let csv = if opts.summary {
        compare_summary_csv(&report.summary)
    } else {
        compare_detail_csv(&rows)
    };
    let markdown = render_compare_markdown(&report, &rows, &remote_only);
    emit_exports(opts, &json, &csv, &markdown)?;
    match opts.format {
        OutputFormat::Json => println!("{json}"),
        OutputFormat::Csv => print!("{csv}"),
        OutputFormat::Table => print_compare_table(&report),
    }
    Ok(())
}

fn compare_languages_field(langs: &[LanguageShare]) -> String {
    langs
        .iter()
        .map(|l| format!("{}:{}:{}", l.name, l.bytes, format_percent(l.percent, 2)))
        .collect::<Vec<_>>()
        .join(";")
}

fn compare_detail_csv(rows: &[CompareLanguageRow]) -> String {
    let mut out: Vec<Vec<String>> = vec![vec![
        "path".into(),
        "name".into(),
        "remote".into(),
        "matched".into(),
        "local_branch".into(),
        "remote_default_branch".into(),
        "branch_state".into(),
        "sync".into(),
        "sync_detail".into(),
        "dirty".into(),
        "local_total_bytes".into(),
        "remote_total_bytes".into(),
        "local_top_language".into(),
        "remote_top_language".into(),
        "top_language_match".into(),
        "languages_match".into(),
        "local_languages".into(),
        "remote_languages".into(),
    ]];
    for r in rows {
        let dirty = match r.dirty {
            Some(true) => "dirty",
            Some(false) => "clean",
            None => "unknown",
        };
        let opt_bool = |v: Option<bool>| match v {
            Some(true) => "true",
            Some(false) => "false",
            None => "unknown",
        };
        out.push(vec![
            r.path.display().to_string(),
            r.local_name.clone(),
            r.remote_name_with_owner
                .clone()
                .or_else(|| r.local_remote.clone())
                .unwrap_or_default(),
            r.matched.to_string(),
            r.local_branch.clone().unwrap_or_default(),
            r.remote_default_branch.clone().unwrap_or_default(),
            r.branch_state.to_string(),
            r.sync.to_string(),
            r.sync_detail.clone(),
            dirty.to_string(),
            r.local_total_bytes.to_string(),
            r.remote_total_bytes
                .map(|v| v.to_string())
                .unwrap_or_default(),
            r.local_top_language.clone().unwrap_or_default(),
            r.remote_top_language.clone().unwrap_or_default(),
            opt_bool(r.top_language_match).to_string(),
            opt_bool(r.languages_match).to_string(),
            compare_languages_field(&r.local_languages),
            r.remote_languages
                .as_deref()
                .map(compare_languages_field)
                .unwrap_or_default(),
        ]);
    }
    crate::output::csv_document(&out)
}

fn compare_summary_csv(summary: &CompareLanguageSummary) -> String {
    let rows: Vec<Vec<String>> = vec![
        vec!["metric".into(), "value".into()],
        vec!["local_repos".into(), summary.local_repos.to_string()],
        vec!["matched".into(), summary.matched.to_string()],
        vec!["unmatched".into(), summary.unmatched.to_string()],
        vec!["remote_only".into(), summary.remote_only.to_string()],
        vec!["sync_synced".into(), summary.sync.synced.to_string()],
        vec!["sync_ahead".into(), summary.sync.ahead.to_string()],
        vec!["sync_behind".into(), summary.sync.behind.to_string()],
        vec!["sync_diverged".into(), summary.sync.diverged.to_string()],
        vec!["sync_unknown".into(), summary.sync.unknown.to_string()],
        vec!["dirty_clean".into(), summary.dirty.clean.to_string()],
        vec!["dirty_dirty".into(), summary.dirty.dirty.to_string()],
        vec!["dirty_unknown".into(), summary.dirty.unknown.to_string()],
        vec!["branch_same".into(), summary.branch.same.to_string()],
        vec![
            "branch_different".into(),
            summary.branch.different.to_string(),
        ],
        vec!["branch_unknown".into(), summary.branch.unknown.to_string()],
        vec![
            "top_language_same".into(),
            summary.top_language.same.to_string(),
        ],
        vec![
            "top_language_different".into(),
            summary.top_language.different.to_string(),
        ],
        vec![
            "top_language_unknown".into(),
            summary.top_language.unknown.to_string(),
        ],
        vec![
            "language_set_same".into(),
            summary.language_set.same.to_string(),
        ],
        vec![
            "language_set_different".into(),
            summary.language_set.different.to_string(),
        ],
        vec![
            "language_set_unknown".into(),
            summary.language_set.unknown.to_string(),
        ],
    ];
    crate::output::csv_document(&rows)
}

fn bool_text(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "是",
        Some(false) => "否",
        None => "未知",
    }
}

fn print_compare_table(report: &LanguagesCompareReport) {
    println!(
        "本地与 GitHub 远端语言/同步对比（owner：{}，类型：{}，接口：{}，凭据来源：{}）",
        report.owner,
        report.owner_type,
        api_label(report.api, report.anonymous),
        report.token_source
    );
    if report.partial {
        println!(
            "结果状态：部分结果（未完成仓库 {} 个；仓库列表{}）",
            report.incomplete_repos,
            if report.list_complete {
                "完整"
            } else {
                "未完整"
            }
        );
    }
    println!(
        "本地扫描：筛选后 {} 个仓库，跳过目录 {} 个；GitHub 可访问远端 {} 个，远端未克隆 {} 个",
        report.filtered_local_repos,
        report.skipped_dirs,
        report.fetched_repos,
        report.summary.remote_only
    );
    println!(
        "汇总：匹配 {} / 未匹配 {}；同步 synced {} / ahead {} / behind {} / diverged {} / unknown {}；修改 clean {} / dirty {} / unknown {}",
        report.summary.matched,
        report.summary.unmatched,
        report.summary.sync.synced,
        report.summary.sync.ahead,
        report.summary.sync.behind,
        report.summary.sync.diverged,
        report.summary.sync.unknown,
        report.summary.dirty.clean,
        report.summary.dirty.dirty,
        report.summary.dirty.unknown
    );
    if !report.filter.is_empty() {
        println!("过滤条件：{}", report.filter.join("  "));
    }
    for w in &report.warnings {
        println!("提示：{w}");
    }
    println!();

    if !report.summary_only {
        if report.local_repos.is_empty() {
            println!("没有匹配的本地仓库。");
        } else {
            let headers = [
                "本地仓库",
                "远端仓库",
                "分支(本地→远端)",
                "同步",
                "修改",
                "主语言(本地→远端)",
                "语言集合",
            ];
            let rows: Vec<Vec<String>> = report
                .local_repos
                .iter()
                .map(|r| {
                    let branch = match (&r.remote_default_branch, &r.local_branch) {
                        (Some(rb), Some(lb)) => format!("{lb}→{rb}"),
                        (Some(rb), None) => format!("<detached>→{rb}"),
                        (None, Some(lb)) => format!("{lb}→—"),
                        (None, None) => "—".into(),
                    };
                    let top = match (&r.local_top_language, &r.remote_top_language) {
                        (Some(a), Some(b)) => format!("{a}→{b}"),
                        (Some(a), None) => format!("{a}→—"),
                        (None, Some(b)) => format!("—→{b}"),
                        (None, None) => "—".into(),
                    };
                    vec![
                        r.path.display().to_string(),
                        r.remote_name_with_owner
                            .clone()
                            .unwrap_or_else(|| "未匹配".into()),
                        branch,
                        r.sync.to_string(),
                        dirty_text(r.dirty).to_string(),
                        top,
                        bool_text(r.languages_match).to_string(),
                    ]
                })
                .collect();
            print_grid(&headers, &rows);
        }
        if report.summary.remote_only > 0 {
            println!(
                "\n远端未克隆：{} 个（表格不展开，完整列表见 JSON 的 remote_only 或使用 missing 命令）",
                report.summary.remote_only
            );
        }
    }
    if report.summary_only {
        println!("（--summary 仅输出汇总；明细见 JSON/CSV）");
    }
    println!("\n口径与限制：");
    for l in &report.limitations {
        println!("  - {l}");
    }
}

fn render_compare_markdown(
    report: &LanguagesCompareReport,
    rows: &[CompareLanguageRow],
    remote_only: &[GitHubRepo],
) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner languages --compare 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- owner：`{}`（{}）\n- 接口：{}（匿名：{}，仅公开：{}）\n- 凭据来源：`{}`\n- 扫描目录：{}\n- 本地仓库（筛选后）：{}；GitHub {}远端：{}；远端未克隆：{}\n- 结果状态：{}（未完成仓库 {} 个；仓库列表{}）\n- 汇总：匹配 {} / 未匹配 {}；同步 synced {} / ahead {} / behind {} / diverged {} / unknown {}；修改 clean {} / dirty {} / unknown {}\n- 过滤：{}\n\n",
        report.version,
        report.owner,
        report.owner_type,
        api_label(report.api, report.anonymous),
        report.anonymous,
        report.public_only,
        report.token_source,
        report.roots.join("  "),
        report.filtered_local_repos,
        if report.public_only { "公开" } else { "可访问" },
        report.fetched_repos,
        report.summary.remote_only,
        if report.partial { "部分结果" } else { "完整" },
        report.incomplete_repos,
        if report.list_complete { "完整" } else { "未完整" },
        report.summary.matched,
        report.summary.unmatched,
        report.summary.sync.synced,
        report.summary.sync.ahead,
        report.summary.sync.behind,
        report.summary.sync.diverged,
        report.summary.sync.unknown,
        report.summary.dirty.clean,
        report.summary.dirty.dirty,
        report.summary.dirty.unknown,
        if report.filter.is_empty() { "无".to_string() } else { report.filter.join("  ") }
    ));
    if !report.unfinished_repos.is_empty() {
        out.push_str(&format!(
            "- 未完成仓库：{}\n",
            report.unfinished_repos.join("、")
        ));
    }
    if let Some(cache) = &report.cache {
        out.push_str(&format!(
            "- 匿名缓存：命中 {}，续查仓库 {} 个，仓库列表续查 {}，本次已保存 {}\n",
            cache.hit, cache.resumed_repos, cache.resumed_repo_list, cache.saved
        ));
    }
    out.push('\n');
    if !report.summary_only {
        out.push_str("## 本地仓库对比明细\n\n| 本地路径 | 远端仓库 | 本地分支 / 远端默认分支 | 同步 | 修改 | 本地主语言 / 远端主语言 | 语言集合一致 | 字节(本地/远端) |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n");
        for r in rows {
            out.push_str(&format!(
                "| {} | {} | {} / {} | {} | {} | {} / {} | {} | {} / {} |\n",
                md_cell(&r.path.display().to_string()),
                md_cell(r.remote_name_with_owner.as_deref().unwrap_or("未匹配")),
                md_cell(r.local_branch.as_deref().unwrap_or("—")),
                md_cell(r.remote_default_branch.as_deref().unwrap_or("—")),
                r.sync,
                dirty_text(r.dirty),
                md_cell(r.local_top_language.as_deref().unwrap_or("—")),
                md_cell(r.remote_top_language.as_deref().unwrap_or("—")),
                bool_text(r.languages_match),
                format_bytes(r.local_total_bytes),
                r.remote_total_bytes
                    .map(format_bytes)
                    .unwrap_or_else(|| "—".into())
            ));
        }
        if !remote_only.is_empty() {
            out.push_str("\n## 远端未克隆仓库\n\n| 仓库 | 可见性 | 主语言 | 字节 | URL |\n| --- | --- | --- | --- | --- |\n");
            for r in remote_only {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} |\n",
                    md_cell(&r.name_with_owner),
                    visibility_label(r.is_private),
                    md_cell(r.top_language.as_deref().unwrap_or("—")),
                    format_bytes(r.total_bytes),
                    md_cell(&r.url)
                ));
            }
        }
        out.push('\n');
    }
    out.push_str("## 口径与限制\n\n");
    for l in &report.limitations {
        out.push_str(&format!("- {l}\n"));
    }
    out
}

// ---------- 入口与导出 ----------

pub(crate) fn run(opts: &Options) -> Result<(), String> {
    if opts.languages_compare {
        let owner = opts
            .github
            .as_deref()
            .ok_or_else(|| "--compare 需要同时指定 --github <owner>".to_string())?;
        run_compare(opts, owner)
    } else if let Some(owner) = opts.github.as_deref() {
        run_github(opts, owner)
    } else {
        run_local(opts)
    }
}

fn emit_exports(opts: &Options, json: &str, csv: &str, markdown: &str) -> Result<(), String> {
    if let Some(path) = opts.json_path.as_deref() {
        write_json_file(path, json)?;
    }
    if let Some(path) = opts.csv_path.as_deref() {
        write_text_file(path, csv)?;
    }
    if let Some(path) = opts.report_path.as_deref() {
        write_text_file(path, markdown)?;
    }
    if opts.format == OutputFormat::Table {
        if let Some(path) = opts.json_path.as_deref() {
            println!("已写入 JSON {path}");
        }
        if let Some(path) = opts.csv_path.as_deref() {
            println!("已写入 CSV {path}");
        }
        if let Some(path) = opts.report_path.as_deref() {
            println!("已写入报告 {path}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_languages_by_extension_and_special_names() {
        assert_eq!(detect_language("src/main.rs"), "Rust");
        assert_eq!(detect_language("Dockerfile"), "Dockerfile");
        assert_eq!(detect_language("dir/Makefile"), "Makefile");
        assert_eq!(detect_language("Cargo.toml"), "TOML");
        assert_eq!(detect_language("scripts/run.SH"), "Shell");
        assert_eq!(detect_language(".bashrc"), "Shell");
        assert_eq!(detect_language("README.md"), "Markdown");
        assert_eq!(detect_language("noextfile"), "Other");
        assert_eq!(detect_language("image.png"), "Other");
    }

    #[test]
    fn parses_ls_tree_and_ignores_submodules() {
        let raw = "100644 blob abc123   120\tsrc/main.rs\x00100755 blob def456    30\tscripts/run.sh\x00160000 commit 789abc    -\tlibs/sub\0";
        let files = parse_ls_tree(raw);
        assert_eq!(
            files,
            vec![
                ("src/main.rs".to_string(), 120),
                ("scripts/run.sh".to_string(), 30)
            ]
        );
    }

    #[test]
    fn aggregates_languages_with_repo_counts_and_top_counts() {
        let a = vec![
            LanguageShare {
                name: "Rust".into(),
                color: None,
                bytes: 300,
                percent: 100.0,
            },
            LanguageShare {
                name: "Shell".into(),
                color: None,
                bytes: 100,
                percent: 25.0,
            },
        ];
        let b = vec![LanguageShare {
            name: "Python".into(),
            color: None,
            bytes: 400,
            percent: 100.0,
        }];
        let items: Vec<(&[LanguageShare], Option<&str>)> =
            vec![(&a, Some("Rust")), (&b, Some("Python"))];
        let (total, rows) = aggregate_languages(&items);
        assert_eq!(total, 800);
        let rust = rows.iter().find(|r| r.name == "Rust").unwrap();
        assert_eq!(rust.bytes, 300);
        assert_eq!(rust.percent, 37.5);
        assert_eq!(rust.repos_count, 1);
        assert_eq!(rust.top_repos_count, 1);
        let shell = rows.iter().find(|r| r.name == "Shell").unwrap();
        assert_eq!(shell.top_repos_count, 0);
    }
}
