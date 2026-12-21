// GitHub GraphQL 客户端：只读分页获取指定 owner 可访问的公开/私有仓库及语言字节。
// 认证只使用 token（GITHUB_TOKEN / GH_TOKEN / `gh auth token`），绝不输出或写入仓库。
// 所有错误信息与响应片段统一脱敏后再展示。

use serde::Serialize;
use serde_json::{Value, json};
use std::process::Command;
use std::time::Duration;

type RawLanguageEdge = (String, Option<String>, u64);

pub(crate) const DEFAULT_GRAPHQL_URL: &str = "https://api.github.com/graphql";
const MAX_ATTEMPTS: u32 = 3;
const MAX_REPO_PAGES: usize = 200;
const MAX_LANGUAGE_PAGES: usize = 20;

/// GitHub 语言占比（字节 + 百分比）。本地统计复用同一结构（color 为 None）。
#[derive(Debug, Clone, Serialize, PartialEq)]
pub(crate) struct LanguageShare {
    pub(crate) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) color: Option<String>,
    pub(crate) bytes: u64,
    pub(crate) percent: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub(crate) struct GitHubRepo {
    pub(crate) name_with_owner: String,
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) ssh_url: Option<String>,
    pub(crate) is_private: bool,
    pub(crate) is_fork: bool,
    pub(crate) is_archived: bool,
    pub(crate) is_empty: bool,
    pub(crate) disk_usage_kb: Option<u64>,
    pub(crate) default_branch: Option<String>,
    pub(crate) default_branch_oid: Option<String>,
    pub(crate) pushed_at: Option<String>,
    pub(crate) updated_at: Option<String>,
    pub(crate) total_bytes: u64,
    pub(crate) top_language: Option<String>,
    pub(crate) languages: Vec<LanguageShare>,
}

impl GitHubRepo {
    /// 用于与本地 remote 匹配的规范化完整远端标识：`github.com/<owner>/<repo>`（小写）。
    pub(crate) fn normalized_key(&self) -> String {
        format!("github.com/{}", self.name_with_owner.to_ascii_lowercase())
    }

    fn merge_language_page(
        &mut self,
        extra_total: u64,
        extra_edges: Vec<(String, Option<String>, u64)>,
    ) {
        let mut entries: Vec<(String, Option<String>, u64)> = self
            .languages
            .iter()
            .map(|l| (l.name.clone(), l.color.clone(), l.bytes))
            .collect();
        entries.extend(extra_edges);
        let total = self.total_bytes.max(extra_total);
        self.languages = build_language_shares(entries, total);
        let sum: u64 = self.languages.iter().map(|l| l.bytes).sum();
        self.total_bytes = total.max(sum);
        self.top_language = self.languages.first().map(|l| l.name.clone());
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub(crate) struct RateLimit {
    pub(crate) limit: u64,
    pub(crate) cost: u64,
    pub(crate) remaining: u64,
    pub(crate) reset_at: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct OwnerFetch {
    pub(crate) owner: String,
    pub(crate) owner_type: String,
    pub(crate) token_source: &'static str,
    pub(crate) pages_fetched: usize,
    pub(crate) total_count: Option<u64>,
    pub(crate) rate_limit: Option<RateLimit>,
    pub(crate) warnings: Vec<String>,
    pub(crate) repos: Vec<GitHubRepo>,
}

struct Token {
    value: String,
    source: &'static str,
}

/// 凭据解析顺序：GITHUB_TOKEN → GH_TOKEN → `gh auth token`。只读取，不打印、不落盘。
fn resolve_token() -> Result<Token, String> {
    for key in ["GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(v) = std::env::var(key) {
            let v = v.trim().to_string();
            if !v.is_empty() {
                return Ok(Token {
                    value: v,
                    source: key,
                });
            }
        }
    }
    match Command::new("gh").args(["auth", "token"]).output() {
        Ok(out) if out.status.success() => {
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if v.is_empty() {
                Err("未检测到 GitHub 凭据：gh auth token 返回空；请先运行 gh auth login 或设置 GITHUB_TOKEN（只读权限即可）".into())
            } else {
                Ok(Token {
                    value: v,
                    source: "gh",
                })
            }
        }
        Ok(_) => Err("未检测到 GitHub 凭据：gh 未登录或无权限；请运行 gh auth login，或设置 GITHUB_TOKEN / GH_TOKEN 环境变量（凭据只用于读取 API，不会输出或上传源码）".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("未检测到 GitHub 凭据：系统未找到 gh 命令且未设置 GITHUB_TOKEN / GH_TOKEN；请安装并登录 gh，或设置环境变量".into()),
        Err(e) => Err(format!(
            "无法通过 gh auth token 获取凭据（{e}）；请设置 GITHUB_TOKEN / GH_TOKEN 环境变量"
        )),
    }
}

fn graphql_url() -> Result<String, String> {
    if let Ok(v) = std::env::var("GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL") {
        let v = v.trim().to_string();
        if !v.is_empty() {
            let lower = v.to_ascii_lowercase();
            let https = lower.starts_with("https://");
            let loopback_http = lower.starts_with("http://127.0.0.1:")
                || lower.starts_with("http://localhost:")
                || lower.starts_with("http://[::1]:");
            if !https && !loopback_http {
                return Err(
                    "GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL 仅允许 https:// 或本机回环 http://127.0.0.1 / localhost / [::1]，避免把凭据明文发往非本机地址"
                        .into(),
                );
            }
            return Ok(v);
        }
    }
    Ok(DEFAULT_GRAPHQL_URL.to_string())
}

struct Client {
    agent: ureq::Agent,
    url: String,
    token: String,
    auth_source: &'static str,
}

impl Client {
    fn new(token: String, auth_source: &'static str, url: String) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout(Duration::from_secs(90))
            .user_agent(concat!("git-repo-scanner/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent,
            url,
            token,
            auth_source,
        }
    }

    fn query(&self, query: &str, variables: Value) -> Result<Value, String> {
        let body = json!({ "query": query, "variables": variables });
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            let request = self
                .agent
                .post(&self.url)
                .set("Authorization", &format!("Bearer {}", self.token))
                .set("Content-Type", "application/json")
                .set("Accept", "application/json");
            match request.send_string(&body.to_string()) {
                Ok(resp) => {
                    let text = resp.into_string().map_err(|e| {
                        redact_text(&format!("读取 GitHub 响应失败：{e}"), Some(&self.token))
                    })?;
                    let value: Value = serde_json::from_str(&text).map_err(|_| {
                        format!(
                            "GitHub 返回了无法解析的响应（已脱敏）：{}",
                            truncate(&redact_text(&text, Some(&self.token)), 300)
                        )
                    })?;
                    if let Some(msg) = graphql_error_message(&value) {
                        return Err(redact_text(&msg, Some(&self.token)));
                    }
                    return Ok(value);
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let retry_after = resp
                        .header("retry-after")
                        .and_then(|v| v.trim().parse::<u64>().ok());
                    let remaining = resp
                        .header("x-ratelimit-remaining")
                        .map(|s| s.trim().to_string());
                    let reset = resp
                        .header("x-ratelimit-reset")
                        .and_then(|v| v.trim().parse::<i64>().ok());
                    let text = resp.into_string().unwrap_or_default();
                    let redacted = redact_text(&text, Some(&self.token));
                    let lower = redacted.to_ascii_lowercase();
                    let primary_rate_limit = (code == 403 || code == 429)
                        && (remaining.as_deref() == Some("0")
                            || lower.contains("api rate limit exceeded"));
                    if primary_rate_limit {
                        let reset_msg = reset
                            .map(|r| format!("，配额重置时间 {}", format_epoch_utc(r)))
                            .unwrap_or_default();
                        return Err(format!(
                            "GitHub API 限流（主配额耗尽，HTTP {code}）{reset_msg}；请稍后重试或使用配额更高的 token。详情：{}",
                            truncate(&redacted, 300)
                        ));
                    }
                    if code == 403 || code == 429 {
                        let secondary = lower.contains("secondary rate limit")
                            || lower.contains("abuse detection")
                            || retry_after.is_some();
                        if secondary {
                            if attempt < MAX_ATTEMPTS && retry_after.unwrap_or(1) <= 5 {
                                let wait = retry_after.unwrap_or(1).clamp(1, 5);
                                std::thread::sleep(Duration::from_secs(wait));
                                continue;
                            }
                            let wait_msg = retry_after
                                .map(|s| format!("，建议等待 {s} 秒后重试"))
                                .unwrap_or_default();
                            return Err(format!(
                                "GitHub API 触发次级限流（HTTP {code}）{wait_msg}；请降低请求频率后重试。详情：{}",
                                truncate(&redacted, 300)
                            ));
                        }
                        return Err(format!(
                            "GitHub API 拒绝请求（HTTP {code}，可能是权限不足或 token 缺少 repo 权限）：{}",
                            truncate(&redacted, 300)
                        ));
                    }
                    if code == 401 {
                        return Err(format!(
                            "GitHub 认证失败（HTTP 401）：token 无效或已过期（来源：{}）。详情：{}",
                            self.auth_source,
                            truncate(&redacted, 300)
                        ));
                    }
                    if code >= 500 && attempt < MAX_ATTEMPTS {
                        std::thread::sleep(Duration::from_millis(300 * u64::from(attempt)));
                        continue;
                    }
                    return Err(format!(
                        "GitHub API 请求失败（HTTP {code}）：{}",
                        truncate(&redacted, 300)
                    ));
                }
                Err(ureq::Error::Transport(t)) => {
                    if attempt < MAX_ATTEMPTS {
                        std::thread::sleep(Duration::from_millis(200 * u64::from(attempt)));
                        continue;
                    }
                    return Err(redact_text(
                        &format!("无法连接 GitHub API：{t}"),
                        Some(&self.token),
                    ));
                }
            }
        }
    }
}

fn graphql_error_message(payload: &Value) -> Option<String> {
    let errors = payload.get("errors")?.as_array()?;
    if errors.is_empty() {
        return None;
    }
    let parts: Vec<String> = errors
        .iter()
        .filter_map(|e| {
            let msg = e.get("message").and_then(Value::as_str)?;
            let typ = e.get("type").and_then(Value::as_str);
            Some(match typ {
                Some(t) => format!("{t}: {msg}"),
                None => msg.to_string(),
            })
        })
        .collect();
    let joined = if parts.is_empty() {
        "未知 GraphQL 错误".to_string()
    } else {
        parts.join("; ")
    };
    let lower = joined.to_ascii_lowercase();
    if joined.contains("RATE_LIMITED") || lower.contains("rate limit") {
        Some(format!(
            "GitHub GraphQL 限流：{joined}；请稍后重试或使用配额更高的 token"
        ))
    } else if joined.contains("NOT_FOUND") || lower.contains("could not resolve to a") {
        Some(format!(
            "GitHub GraphQL 查询失败（未找到或无权限）：{joined}"
        ))
    } else {
        Some(format!("GitHub GraphQL 返回错误：{joined}"))
    }
}

const OWNER_REPOS_QUERY: &str = r#"
query($login: String!, $cursor: String) {
  rateLimit { limit cost remaining resetAt }
  repositoryOwner(login: $login) {
    __typename
    login
    ... on User {
      repositories(first: 100, after: $cursor, affiliations: [OWNER], ownerAffiliations: [OWNER], orderBy: {field: NAME, direction: ASC}) {
        totalCount
        pageInfo { hasNextPage endCursor }
        nodes { ...RepoFields }
      }
    }
    ... on Organization {
      repositories(first: 100, after: $cursor, orderBy: {field: NAME, direction: ASC}) {
        totalCount
        pageInfo { hasNextPage endCursor }
        nodes { ...RepoFields }
      }
    }
  }
}
fragment RepoFields on Repository {
  nameWithOwner
  name
  url
  sshUrl
  isPrivate
  isFork
  isArchived
  isEmpty
  diskUsage
  pushedAt
  updatedAt
  defaultBranchRef {
    name
    target {
      ... on Commit { oid }
    }
  }
  languages(first: 100, orderBy: {field: SIZE, direction: DESC}) {
    totalSize
    pageInfo { hasNextPage endCursor }
    edges {
      size
      node { name color }
    }
  }
}
"#;

const LANGUAGES_QUERY: &str = r#"
query($owner: String!, $name: String!, $cursor: String) {
  rateLimit { limit cost remaining resetAt }
  repository(owner: $owner, name: $name) {
    languages(first: 100, after: $cursor, orderBy: {field: SIZE, direction: DESC}) {
      totalSize
      pageInfo { hasNextPage endCursor }
      edges {
        size
        node { name color }
      }
    }
  }
}
"#;

struct ParsedOwnerPage {
    owner_type: String,
    repos: Vec<(GitHubRepo, Option<String>)>,
    has_next_page: bool,
    end_cursor: Option<String>,
    total_count: Option<u64>,
    rate_limit: Option<RateLimit>,
}

struct ParsedLanguagesPage {
    edges: Vec<RawLanguageEdge>,
    total_size: u64,
    has_next_page: bool,
    end_cursor: Option<String>,
}

struct LanguageConnection {
    total_size: u64,
    edges: Vec<RawLanguageEdge>,
    has_next_page: bool,
    end_cursor: Option<String>,
}

fn parse_rate_limit(payload: &Value) -> Option<RateLimit> {
    let rl = payload.pointer("/data/rateLimit")?;
    if rl.is_null() {
        return None;
    }
    Some(RateLimit {
        limit: rl.get("limit").and_then(Value::as_u64).unwrap_or(0),
        cost: rl.get("cost").and_then(Value::as_u64).unwrap_or(0),
        remaining: rl.get("remaining").and_then(Value::as_u64).unwrap_or(0),
        reset_at: rl
            .get("resetAt")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn parse_language_connection(conn: &Value) -> LanguageConnection {
    let total = conn.get("totalSize").and_then(Value::as_u64).unwrap_or(0);
    let mut edges = Vec::new();
    if let Some(arr) = conn.get("edges").and_then(Value::as_array) {
        for edge in arr {
            let size = edge.get("size").and_then(Value::as_u64).unwrap_or(0);
            let Some(name) = edge.pointer("/node/name").and_then(Value::as_str) else {
                continue;
            };
            if size == 0 {
                continue;
            }
            let color = edge
                .pointer("/node/color")
                .and_then(Value::as_str)
                .map(str::to_string);
            edges.push((name.to_string(), color, size));
        }
    }
    let has_more = conn
        .pointer("/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let end_cursor = conn
        .pointer("/pageInfo/endCursor")
        .and_then(Value::as_str)
        .map(str::to_string);
    LanguageConnection {
        total_size: total,
        edges,
        has_next_page: has_more,
        end_cursor,
    }
}

fn parse_repo_node(node: &Value) -> Result<(GitHubRepo, Option<String>), String> {
    let name_with_owner = node
        .get("nameWithOwner")
        .and_then(Value::as_str)
        .ok_or_else(|| "GitHub GraphQL 返回的仓库缺少 nameWithOwner".to_string())?
        .to_string();
    let name = node
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            name_with_owner
                .rsplit('/')
                .next()
                .unwrap_or(&name_with_owner)
                .to_string()
        });
    let url = node
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ssh_url = node
        .get("sshUrl")
        .and_then(Value::as_str)
        .map(str::to_string);
    let is_private = node
        .get("isPrivate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_fork = node.get("isFork").and_then(Value::as_bool).unwrap_or(false);
    let is_archived = node
        .get("isArchived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_empty = node
        .get("isEmpty")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let disk_usage_kb = node
        .get("diskUsage")
        .and_then(Value::as_i64)
        .filter(|v| *v >= 0)
        .map(|v| v as u64);
    let default_ref = node.get("defaultBranchRef").filter(|v| !v.is_null());
    let default_branch = default_ref
        .and_then(|r| r.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let default_branch_oid = default_ref
        .and_then(|r| r.pointer("/target/oid"))
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase());
    let pushed_at = node
        .get("pushedAt")
        .and_then(Value::as_str)
        .map(str::to_string);
    let updated_at = node
        .get("updatedAt")
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut lang_cursor = None;
    let mut entries: Vec<RawLanguageEdge> = Vec::new();
    let mut total_size: u64 = 0;
    if let Some(conn) = node.get("languages").filter(|v| v.is_object()) {
        let parsed = parse_language_connection(conn);
        total_size = parsed.total_size;
        entries.extend(parsed.edges);
        if parsed.has_next_page {
            lang_cursor = parsed.end_cursor;
        }
    }
    let sum: u64 = entries.iter().map(|e| e.2).sum();
    let total_bytes = total_size.max(sum);
    let languages = build_language_shares(entries, total_bytes);
    let top_language = languages.first().map(|l| l.name.clone());

    Ok((
        GitHubRepo {
            name_with_owner,
            name,
            url,
            ssh_url,
            is_private,
            is_fork,
            is_archived,
            is_empty,
            disk_usage_kb,
            default_branch,
            default_branch_oid,
            pushed_at,
            updated_at,
            total_bytes,
            top_language,
            languages,
        },
        lang_cursor,
    ))
}

fn parse_owner_page(payload: &Value) -> Result<ParsedOwnerPage, String> {
    let data = payload
        .get("data")
        .ok_or_else(|| "GitHub GraphQL 响应缺少 data 字段".to_string())?;
    let rate_limit = parse_rate_limit(payload);
    let owner = data
        .get("repositoryOwner")
        .filter(|v| v.is_object())
        .ok_or_else(|| "找不到 GitHub 用户/组织，或当前凭据无权访问".to_string())?;
    let owner_type = owner
        .get("__typename")
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_string();
    let repos_conn = owner
        .get("repositories")
        .filter(|v| v.is_object())
        .ok_or_else(|| "GitHub GraphQL 响应缺少 repositories".to_string())?;
    let total_count = repos_conn.get("totalCount").and_then(Value::as_u64);
    let has_next_page = repos_conn
        .pointer("/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let end_cursor = repos_conn
        .pointer("/pageInfo/endCursor")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut repos = Vec::new();
    if let Some(nodes) = repos_conn.get("nodes").and_then(Value::as_array) {
        for node in nodes {
            if node.is_null() {
                continue;
            }
            repos.push(parse_repo_node(node)?);
        }
    }
    Ok(ParsedOwnerPage {
        owner_type,
        repos,
        has_next_page,
        end_cursor,
        total_count,
        rate_limit,
    })
}

fn parse_languages_page(payload: &Value, repo: &str) -> Result<ParsedLanguagesPage, String> {
    let repository = payload
        .pointer("/data/repository")
        .filter(|v| v.is_object())
        .ok_or_else(|| format!("仓库 {repo} 不存在或当前凭据无权访问"))?;
    let conn = repository
        .get("languages")
        .filter(|v| v.is_object())
        .ok_or_else(|| format!("仓库 {repo} 的 languages 数据缺失"))?;
    let parsed = parse_language_connection(conn);
    Ok(ParsedLanguagesPage {
        edges: parsed.edges,
        total_size: parsed.total_size,
        has_next_page: parsed.has_next_page,
        end_cursor: parsed.end_cursor,
    })
}

/// 获取指定 owner 的全部可访问仓库（公开 + 私有），自动分页并补齐每个仓库的语言分页。
pub(crate) fn fetch_owner(owner: &str) -> Result<OwnerFetch, String> {
    let owner = owner.trim();
    if owner.is_empty() {
        return Err("--github 需要指定 owner（GitHub 用户名或组织名）".into());
    }
    let token = resolve_token()?;
    let auth_source = token.source;
    let client = Client::new(token.value, auth_source, graphql_url()?);

    let mut repos: Vec<GitHubRepo> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages_fetched = 0usize;
    let mut owner_type = String::new();
    let mut total_count = None;
    let mut rate_limit = None;

    loop {
        pages_fetched += 1;
        if pages_fetched > MAX_REPO_PAGES {
            return Err(format!(
                "仓库分页超过上限（{MAX_REPO_PAGES} 页），已中止；请检查 owner 是否正确"
            ));
        }
        let payload = client.query(
            OWNER_REPOS_QUERY,
            json!({ "login": owner, "cursor": cursor }),
        )?;
        if payload
            .pointer("/data/repositoryOwner")
            .map(Value::is_null)
            .unwrap_or(true)
        {
            return Err(format!(
                "找不到 GitHub 用户/组织 {owner}，或当前凭据无权访问（已脱敏，不会输出凭据）"
            ));
        }
        let page = parse_owner_page(&payload)?;
        if !page.owner_type.is_empty() {
            owner_type = page.owner_type;
        }
        if page.total_count.is_some() {
            total_count = page.total_count;
        }
        if page.rate_limit.is_some() {
            rate_limit = page.rate_limit;
        }
        for (mut repo, mut lang_cursor) in page.repos {
            let mut lang_pages = 0usize;
            while let Some(c) = lang_cursor {
                lang_pages += 1;
                if lang_pages > MAX_LANGUAGE_PAGES {
                    return Err(format!(
                        "仓库 {} 的语言分页超过上限，已中止",
                        repo.name_with_owner
                    ));
                }
                let Some((owner_part, name_part)) = repo.name_with_owner.split_once('/') else {
                    return Err(format!(
                        "GitHub 返回的仓库名格式异常：{}",
                        repo.name_with_owner
                    ));
                };
                let payload = client.query(
                    LANGUAGES_QUERY,
                    json!({ "owner": owner_part, "name": name_part, "cursor": c }),
                )?;
                let extra = parse_languages_page(&payload, &repo.name_with_owner)?;
                repo.merge_language_page(extra.total_size, extra.edges);
                lang_cursor = if extra.has_next_page {
                    extra.end_cursor
                } else {
                    None
                };
            }
            repos.push(repo);
        }
        if page.has_next_page {
            match page.end_cursor {
                Some(c) if !c.is_empty() => cursor = Some(c),
                _ => {
                    return Err("GitHub 分页信息异常：hasNextPage=true 但缺少 endCursor".into());
                }
            }
        } else {
            break;
        }
    }

    repos.sort_by(|a, b| {
        a.name_with_owner
            .to_ascii_lowercase()
            .cmp(&b.name_with_owner.to_ascii_lowercase())
    });

    let mut warnings = Vec::new();
    if let Some(rl) = &rate_limit {
        if rl.remaining == 0 {
            warnings.push("GitHub API 配额已耗尽（remaining=0），后续查询可能被限流".to_string());
        } else if rl.remaining <= 50 {
            warnings.push(format!(
                "GitHub API 配额剩余较低（remaining={}/{}）",
                rl.remaining, rl.limit
            ));
        }
    }

    Ok(OwnerFetch {
        owner: owner.to_string(),
        owner_type,
        token_source: auth_source,
        pages_fetched,
        total_count,
        rate_limit,
        warnings,
        repos,
    })
}

/// 由语言字节条目构建排序后的占比列表；重复语言会合并字节。
pub(crate) fn build_language_shares(
    entries: Vec<(String, Option<String>, u64)>,
    total: u64,
) -> Vec<LanguageShare> {
    let mut merged: std::collections::BTreeMap<String, (Option<String>, u64)> =
        std::collections::BTreeMap::new();
    for (name, color, bytes) in entries {
        if bytes == 0 {
            continue;
        }
        let e = merged.entry(name).or_insert((None, 0));
        if e.0.is_none() && color.is_some() {
            e.0 = color;
        }
        e.1 = e.1.saturating_add(bytes);
    }
    let sum: u64 = merged.values().map(|(_, b)| *b).sum();
    let denom = if total > 0 { total.max(sum) } else { sum };
    let mut shares: Vec<LanguageShare> = merged
        .into_iter()
        .map(|(name, (color, bytes))| {
            let percent = if denom > 0 {
                round2(bytes as f64 * 100.0 / denom as f64)
            } else {
                0.0
            };
            LanguageShare {
                name,
                color,
                bytes,
                percent,
            }
        })
        .collect();
    shares.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    shares
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// 脱敏任意文本：替换已知凭据、Bearer 值以及 gh*/github_pat_* 形式的 token。
pub(crate) fn redact_text(input: &str, secret: Option<&str>) -> String {
    let mut text = input.to_string();
    if let Some(secret) = secret {
        if !secret.is_empty() {
            text = text.replace(secret, "***");
        }
    }
    text = mask_bearer(&text);
    mask_token_prefixes(&text)
}

fn mask_bearer(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(idx) = lower.find("bearer ") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..idx]);
        out.push_str(&rest[idx..idx + 7]);
        let after = &rest[idx + 7..];
        let end = after
            .char_indices()
            .find(|(_, c)| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';'))
            .map(|(i, _)| i)
            .unwrap_or(after.len());
        if end > 0 {
            out.push_str("***");
        }
        rest = &after[end..];
    }
    out
}

fn mask_token_prefixes(input: &str) -> String {
    const PREFIXES: [&str; 6] = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched: Option<&str> = None;
        for prefix in PREFIXES {
            if input[i..].starts_with(prefix) {
                let boundary_ok = i == 0 || {
                    let prev = bytes[i - 1] as char;
                    !prev.is_ascii_alphanumeric() && prev != '_'
                };
                if boundary_ok {
                    matched = Some(prefix);
                    break;
                }
            }
        }
        if let Some(prefix) = matched {
            out.push_str(prefix);
            out.push_str("***");
            i += prefix.len();
            while i < bytes.len() {
                let c = bytes[i] as char;
                if c.is_ascii_alphanumeric() || c == '_' {
                    i += 1;
                } else {
                    break;
                }
            }
        } else {
            let ch = input[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

/// Unix 秒转 UTC RFC3339 字符串（不引入额外时间库）。
pub(crate) fn format_epoch_utc(epoch: i64) -> String {
    let days = epoch.div_euclid(86400);
    let secs = epoch.rem_euclid(86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_masks_tokens_and_bearer_values() {
        let text =
            "token ghp_SECRET123 rejected; Authorization: Bearer abc.def; other github_pat_ABC_def";
        let out = redact_text(text, None);
        assert!(!out.contains("SECRET123"));
        assert!(!out.contains("abc.def"));
        assert!(!out.contains("ABC_def"));
        assert_eq!(
            out,
            "token ghp_*** rejected; Authorization: Bearer ***; other github_pat_***"
        );
        // 已脱敏文本里的字面量 *** 不会误伤
        assert_eq!(
            redact_text("https://***@github.com/acme/demo.git", None),
            "https://***@github.com/acme/demo.git"
        );
        let secret = "my-secret-value";
        let out2 = redact_text("failed with my-secret-value", Some(secret));
        assert!(!out2.contains(secret));
        assert!(out2.contains("***"));
    }

    #[test]
    fn epoch_formats_utc() {
        assert_eq!(format_epoch_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_epoch_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_epoch_utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn parses_owner_page_with_languages_empty_repo_and_pagination() {
        let payload = json!({
            "data": {
                "rateLimit": {"limit": 5000, "cost": 1, "remaining": 4999, "resetAt": "2026-12-21T00:00:00Z"},
                "repositoryOwner": {
                    "__typename": "User",
                    "repositories": {
                        "totalCount": 3,
                        "pageInfo": {"hasNextPage": true, "endCursor": "cursor-2"},
                        "nodes": [
                            {
                                "nameWithOwner": "Sunrisies/demo",
                                "name": "demo",
                                "url": "https://github.com/Sunrisies/demo",
                                "sshUrl": "git@github.com:Sunrisies/demo.git",
                                "isPrivate": true,
                                "isFork": false,
                                "isArchived": false,
                                "isEmpty": false,
                                "diskUsage": 1024,
                                "pushedAt": "2026-01-01T00:00:00Z",
                                "updatedAt": "2026-01-02T00:00:00Z",
                                "defaultBranchRef": {"name": "main", "target": {"oid": "ABC123"}},
                                "languages": {
                                    "totalSize": 1000,
                                    "pageInfo": {"hasNextPage": true, "endCursor": "lang-cursor"},
                                    "edges": [
                                        {"size": 750, "node": {"name": "Rust", "color": "#dea584"}},
                                        {"size": 250, "node": {"name": "Shell", "color": "#89e051"}}
                                    ]
                                }
                            },
                            {
                                "nameWithOwner": "Sunrisies/empty",
                                "name": "empty",
                                "url": "https://github.com/Sunrisies/empty",
                                "sshUrl": "git@github.com:Sunrisies/empty.git",
                                "isPrivate": false,
                                "isFork": true,
                                "isArchived": true,
                                "isEmpty": true,
                                "diskUsage": 0,
                                "defaultBranchRef": null,
                                "languages": {"totalSize": 0, "pageInfo": {"hasNextPage": false, "endCursor": null}, "edges": []}
                            }
                        ]
                    }
                }
            }
        });
        let page = parse_owner_page(&payload).unwrap();
        assert_eq!(page.owner_type, "User");
        assert!(page.has_next_page);
        assert_eq!(page.end_cursor.as_deref(), Some("cursor-2"));
        assert_eq!(page.total_count, Some(3));
        let rl = page.rate_limit.unwrap();
        assert_eq!(rl.remaining, 4999);
        assert_eq!(page.repos.len(), 2);

        let (demo, lang_cursor) = &page.repos[0];
        assert_eq!(demo.normalized_key(), "github.com/sunrisies/demo");
        assert!(demo.is_private);
        assert!(!demo.is_empty);
        assert_eq!(demo.default_branch.as_deref(), Some("main"));
        assert_eq!(demo.default_branch_oid.as_deref(), Some("abc123"));
        assert_eq!(demo.languages.len(), 2);
        assert_eq!(demo.languages[0].name, "Rust");
        assert_eq!(demo.languages[0].bytes, 750);
        assert_eq!(demo.languages[0].percent, 75.0);
        assert_eq!(demo.languages[0].color.as_deref(), Some("#dea584"));
        assert_eq!(demo.top_language.as_deref(), Some("Rust"));
        assert_eq!(lang_cursor.as_deref(), Some("lang-cursor"));

        let (empty, empty_cursor) = &page.repos[1];
        assert!(empty.is_empty);
        assert!(empty.is_fork);
        assert!(empty.is_archived);
        assert!(empty.languages.is_empty());
        assert_eq!(empty.top_language, None);
        assert_eq!(empty.default_branch, None);
        assert_eq!(*empty_cursor, None);
    }

    #[test]
    fn merges_extra_language_page_and_recomputes_percentages() {
        let mut repo = GitHubRepo {
            name_with_owner: "Sunrisies/demo".into(),
            name: "demo".into(),
            url: "https://github.com/Sunrisies/demo".into(),
            ssh_url: None,
            is_private: false,
            is_fork: false,
            is_archived: false,
            is_empty: false,
            disk_usage_kb: None,
            default_branch: Some("main".into()),
            default_branch_oid: Some("abc".into()),
            pushed_at: None,
            updated_at: None,
            total_bytes: 100,
            top_language: Some("Rust".into()),
            languages: build_language_shares(vec![("Rust".into(), None, 100)], 100),
        };
        let extra = json!({
            "data": {
                "repository": {
                    "languages": {
                        "totalSize": 200,
                        "pageInfo": {"hasNextPage": false, "endCursor": null},
                        "edges": [{"size": 100, "node": {"name": "Python", "color": "#3572A5"}}]
                    }
                }
            }
        });
        let page = parse_languages_page(&extra, "Sunrisies/demo").unwrap();
        assert!(!page.has_next_page);
        repo.merge_language_page(page.total_size, page.edges);
        assert_eq!(repo.total_bytes, 200);
        assert_eq!(repo.languages.len(), 2);
        // 同字节时按名称升序：Python 在前，Rust 在后；两者占比均为 50%
        assert_eq!(repo.languages[0].name, "Python");
        assert_eq!(repo.languages[0].percent, 50.0);
        assert_eq!(repo.languages[1].name, "Rust");
        assert_eq!(repo.languages[1].percent, 50.0);
    }

    #[test]
    fn graphql_error_message_detects_rate_limit_and_not_found() {
        let payload =
            json!({"errors": [{"type": "RATE_LIMITED", "message": "API rate limit exceeded"}]});
        let msg = graphql_error_message(&payload).unwrap();
        assert!(msg.contains("限流"));
        let payload2 =
            json!({"errors": [{"type": "NOT_FOUND", "message": "Could not resolve to a User"}]});
        let msg2 = graphql_error_message(&payload2).unwrap();
        assert!(msg2.contains("未找到"));
        assert!(graphql_error_message(&json!({"data": {}})).is_none());
    }
}
