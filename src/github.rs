// GitHub GraphQL 客户端：只读分页获取指定 owner 可访问的公开/私有仓库及语言字节。
// 认证只使用 token（GITHUB_TOKEN / GH_TOKEN / `gh auth token`），绝不输出或写入仓库。
// 所有错误信息与响应片段统一脱敏后再展示。

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type RawLanguageEdge = (String, Option<String>, u64);

pub(crate) const DEFAULT_GRAPHQL_URL: &str = "https://api.github.com/graphql";
pub(crate) const DEFAULT_API_URL: &str = "https://api.github.com";
const MAX_ATTEMPTS: u32 = 3;
const MAX_REPO_PAGES: usize = 200;
const MAX_REST_REPO_PAGES: usize = 100;
const MAX_LANGUAGE_PAGES: usize = 20;
const REST_CACHE_SCHEMA: u32 = 1;
const REST_CACHE_TTL_SECS: u64 = 24 * 3600;

/// GitHub 语言占比（字节 + 百分比）。本地统计复用同一结构（color 为 None）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct LanguageShare {
    pub(crate) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) color: Option<String>,
    pub(crate) bytes: u64,
    pub(crate) percent: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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
    /// 是否已完整获取该仓库的语言数据（REST 匿名模式限流/错误时可能为 false）。
    #[serde(default = "default_true")]
    pub(crate) languages_complete: bool,
}

fn default_true() -> bool {
    true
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct RateLimit {
    pub(crate) limit: u64,
    pub(crate) cost: u64,
    pub(crate) remaining: u64,
    pub(crate) reset_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct CacheInfo {
    pub(crate) hit: bool,
    pub(crate) resumed_repos: usize,
    pub(crate) resumed_repo_list: bool,
    pub(crate) saved: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct OwnerFetch {
    pub(crate) owner: String,
    pub(crate) owner_type: String,
    pub(crate) token_source: &'static str,
    pub(crate) api: &'static str,
    pub(crate) anonymous: bool,
    pub(crate) public_only: bool,
    pub(crate) pages_fetched: usize,
    pub(crate) total_count: Option<u64>,
    pub(crate) rate_limit: Option<RateLimit>,
    pub(crate) warnings: Vec<String>,
    pub(crate) repos: Vec<GitHubRepo>,
    pub(crate) partial: bool,
    pub(crate) list_complete: bool,
    pub(crate) incomplete_repos: usize,
    pub(crate) unfinished_repos: Vec<String>,
    pub(crate) cache: Option<CacheInfo>,
}

struct Token {
    value: String,
    source: &'static str,
}

/// 凭据解析顺序：GITHUB_TOKEN → GH_TOKEN → `gh auth token`。
/// 只读取，不打印、不落盘。未发现任何凭据时返回 None（调用方自动使用匿名 REST 公开查询）。
fn resolve_token() -> Option<Token> {
    for key in ["GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(v) = std::env::var(key) {
            let v = v.trim().to_string();
            if !v.is_empty() {
                return Some(Token {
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
                None
            } else {
                Some(Token {
                    value: v,
                    source: "gh",
                })
            }
        }
        _ => None,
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

/// 自定义 REST API 端点：仅允许 https:// 或本机回环 http（测试/兼容自建端点）。
fn api_base_url() -> Result<String, String> {
    if let Ok(v) = std::env::var("GIT_REPO_SCANNER_GITHUB_API_URL") {
        let v = v.trim().trim_end_matches('/').to_string();
        if !v.is_empty() {
            let lower = v.to_ascii_lowercase();
            let https = lower.starts_with("https://");
            let loopback_http = lower.starts_with("http://127.0.0.1:")
                || lower.starts_with("http://localhost:")
                || lower.starts_with("http://[::1]:");
            if !https && !loopback_http {
                return Err(
                    "GIT_REPO_SCANNER_GITHUB_API_URL 仅允许 https:// 或本机回环 http://127.0.0.1 / localhost / [::1]"
                        .into(),
                );
            }
            return Ok(v);
        }
    }
    Ok(DEFAULT_API_URL.to_string())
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
      repositories(first: 100, after: $cursor, ownerAffiliations: [OWNER], orderBy: {field: NAME, direction: ASC}) {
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
            languages_complete: true,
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

/// 获取指定 owner 的仓库与语言数据。
/// - `anonymous=true`（`--anonymous`）：完全不读取/发送任何凭据、不调用 gh，强制匿名 REST 公开查询；
/// - `anonymous=false`：若存在凭据（GITHUB_TOKEN → GH_TOKEN → gh auth token）则使用已认证 GraphQL
///   （保留私有仓库能力；无效凭据返回明确认证错误，绝不静默回退匿名）；无凭据时自动匿名 REST。
pub(crate) fn fetch_owner(owner: &str, anonymous: bool) -> Result<OwnerFetch, String> {
    let owner = owner.trim();
    if owner.is_empty() {
        return Err("--github 需要指定 owner（GitHub 用户名或组织名）".into());
    }
    if anonymous {
        return fetch_owner_rest(owner, "anonymous");
    }
    match resolve_token() {
        Some(token) => {
            let auth_source = token.source;
            fetch_owner_graphql(owner, token, auth_source)
        }
        None => fetch_owner_rest(owner, "anonymous"),
    }
}

fn fetch_owner_graphql(
    owner: &str,
    token: Token,
    auth_source: &'static str,
) -> Result<OwnerFetch, String> {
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
        api: "graphql",
        anonymous: false,
        public_only: false,
        pages_fetched,
        total_count,
        rate_limit,
        warnings,
        repos,
        partial: false,
        list_complete: true,
        incomplete_repos: 0,
        unfinished_repos: Vec::new(),
        cache: None,
    })
}

// ---------- 匿名 REST 公开仓库查询（无凭据 / --anonymous） ----------

#[derive(Debug, Clone, Default)]
struct RestMeta {
    limit: Option<u64>,
    remaining: Option<u64>,
    reset_epoch: Option<i64>,
    retry_after: Option<u64>,
    link_next: bool,
}

#[derive(Debug, Clone)]
enum RestError {
    RateLimited { message: String },
    Unauthorized(String),
    Status { code: u16, message: String },
    Other(String),
}

impl RestError {
    fn message(&self) -> String {
        match self {
            RestError::RateLimited { message } => message.clone(),
            RestError::Unauthorized(m) => m.clone(),
            RestError::Status { message, .. } => message.clone(),
            RestError::Other(m) => m.clone(),
        }
    }

    fn is_not_found(&self) -> bool {
        matches!(self, RestError::Status { code: 404, .. })
    }
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_epoch_u64() -> u64 {
    now_epoch().max(0) as u64
}

fn parse_rest_headers(resp: &ureq::Response) -> RestMeta {
    RestMeta {
        limit: resp
            .header("x-ratelimit-limit")
            .and_then(|v| v.trim().parse::<u64>().ok()),
        remaining: resp
            .header("x-ratelimit-remaining")
            .and_then(|v| v.trim().parse::<u64>().ok()),
        reset_epoch: resp
            .header("x-ratelimit-reset")
            .and_then(|v| v.trim().parse::<i64>().ok()),
        retry_after: resp
            .header("retry-after")
            .and_then(|v| v.trim().parse::<u64>().ok()),
        link_next: resp
            .header("link")
            .map(|l| l.contains("rel=\"next\"") || l.contains("rel=next"))
            .unwrap_or(false),
    }
}

fn merge_rate_limit(current: &mut Option<RateLimit>, meta: &RestMeta) {
    if meta.remaining.is_none() && meta.limit.is_none() && meta.reset_epoch.is_none() {
        return;
    }
    let prev = current.clone();
    *current = Some(RateLimit {
        limit: meta
            .limit
            .unwrap_or_else(|| prev.as_ref().map(|r| r.limit).unwrap_or(0)),
        cost: 0,
        remaining: meta
            .remaining
            .unwrap_or_else(|| prev.as_ref().map(|r| r.remaining).unwrap_or(0)),
        reset_at: meta
            .reset_epoch
            .map(format_epoch_utc)
            .or_else(|| prev.as_ref().and_then(|r| r.reset_at.clone())),
    });
}

fn rate_limit_reset_suffix(meta: &RestMeta) -> String {
    let mut out = String::new();
    if let Some(epoch) = meta.reset_epoch {
        out.push_str(&format!("，配额重置时间 {}", format_epoch_utc(epoch)));
        let secs = (epoch - now_epoch()).max(0);
        out.push_str(&format!("（约 {secs} 秒后）"));
    }
    if let Some(ra) = meta.retry_after {
        out.push_str(&format!("，Retry-After {ra} 秒"));
    }
    out
}

struct RestClient {
    agent: ureq::Agent,
    base: String,
}

impl RestClient {
    fn new(base: String) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout(Duration::from_secs(90))
            .user_agent(concat!("git-repo-scanner/", env!("CARGO_PKG_VERSION")))
            .build();
        Self { agent, base }
    }

    /// 匿名只读 GET：绝不附加 Authorization 头；处理主/次级限流、Retry-After 与 5xx 重试。
    fn get(&self, path_or_url: &str) -> Result<(Value, RestMeta), RestError> {
        let url = if path_or_url.starts_with("https://") || path_or_url.starts_with("http://") {
            path_or_url.to_string()
        } else {
            format!("{}{}", self.base, path_or_url)
        };
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            let request = self
                .agent
                .get(&url)
                .set("Accept", "application/vnd.github+json")
                .set("X-GitHub-Api-Version", "2022-11-28");
            match request.call() {
                Ok(resp) => {
                    let meta = parse_rest_headers(&resp);
                    let text = resp
                        .into_string()
                        .map_err(|e| RestError::Other(format!("读取 GitHub 响应失败：{e}")))?;
                    let value: Value = serde_json::from_str(&text).map_err(|_| {
                        RestError::Other(format!(
                            "GitHub 返回了无法解析的响应（已脱敏）：{}",
                            truncate(&redact_text(&text, None), 300)
                        ))
                    })?;
                    return Ok((value, meta));
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let meta = parse_rest_headers(&resp);
                    let text = resp.into_string().unwrap_or_default();
                    let redacted = redact_text(&text, None);
                    let lower = redacted.to_ascii_lowercase();
                    let primary_rate_limit = (code == 403 || code == 429)
                        && (meta.remaining == Some(0)
                            || (lower.contains("api rate limit exceeded")
                                && !lower.contains("secondary rate limit")));
                    if primary_rate_limit {
                        let message = format!(
                            "GitHub API 限流（主配额耗尽，HTTP {code}）{}；请稍后重试或改用有效凭据的已认证 GraphQL（匿名公开查询配额较低）。详情：{}",
                            rate_limit_reset_suffix(&meta),
                            truncate(&redacted, 300)
                        );
                        return Err(RestError::RateLimited { message });
                    }
                    if code == 403 || code == 429 {
                        let secondary = lower.contains("secondary rate limit")
                            || lower.contains("abuse detection")
                            || meta.retry_after.is_some();
                        if secondary {
                            let wait = meta.retry_after.unwrap_or(1).clamp(1, 3600);
                            if attempt < MAX_ATTEMPTS && wait <= 5 {
                                std::thread::sleep(Duration::from_secs(wait));
                                continue;
                            }
                            let message = format!(
                                "GitHub API 触发次级限流（HTTP {code}），建议等待 {wait} 秒后重试{}。详情：{}",
                                rate_limit_reset_suffix(&meta),
                                truncate(&redacted, 300)
                            );
                            return Err(RestError::RateLimited { message });
                        }
                        return Err(RestError::Status {
                            code,
                            message: format!(
                                "GitHub API 拒绝请求（HTTP {code}）：{}",
                                truncate(&redacted, 300)
                            ),
                        });
                    }
                    if code == 401 {
                        return Err(RestError::Unauthorized(format!(
                            "GitHub 认证失败（HTTP 401）：token 无效或已过期。详情：{}",
                            truncate(&redacted, 300)
                        )));
                    }
                    if code >= 500 && attempt < MAX_ATTEMPTS {
                        std::thread::sleep(Duration::from_millis(300 * u64::from(attempt)));
                        continue;
                    }
                    return Err(RestError::Status {
                        code,
                        message: format!(
                            "GitHub API 请求失败（HTTP {code}）：{}",
                            truncate(&redacted, 300)
                        ),
                    });
                }
                Err(ureq::Error::Transport(t)) => {
                    if attempt < MAX_ATTEMPTS {
                        std::thread::sleep(Duration::from_millis(200 * u64::from(attempt)));
                        continue;
                    }
                    return Err(RestError::Other(redact_text(
                        &format!("无法连接 GitHub API：{t}"),
                        None,
                    )));
                }
            }
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct RestCache {
    schema: u32,
    scope: String,
    owner: String,
    owner_type: String,
    owner_login: String,
    list_complete: bool,
    next_page: u64,
    repos: Vec<GitHubRepo>,
    saved_at: u64,
}

fn cache_base_dir() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("GIT_REPO_SCANNER_CACHE_DIR") {
        let v = v.trim();
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    if let Ok(v) = std::env::var("XDG_CACHE_HOME") {
        let v = v.trim();
        if !v.is_empty() {
            return Some(PathBuf::from(v).join("git-repo-scanner"));
        }
    }
    if cfg!(windows) {
        if let Ok(v) = std::env::var("LOCALAPPDATA") {
            let v = v.trim();
            if !v.is_empty() {
                return Some(PathBuf::from(v).join("git-repo-scanner").join("cache"));
            }
        }
    }
    if let Ok(v) = std::env::var("HOME") {
        let v = v.trim();
        if !v.is_empty() {
            return Some(PathBuf::from(v).join(".cache").join("git-repo-scanner"));
        }
    }
    if let Ok(v) = std::env::var("TEMP") {
        let v = v.trim();
        if !v.is_empty() {
            return Some(PathBuf::from(v).join("git-repo-scanner-cache"));
        }
    }
    Some(std::env::temp_dir().join("git-repo-scanner-cache"))
}

/// 匿名缓存固定写入 `rest-anonymous/` 命名空间，与任何已认证数据隔离。
fn anonymous_cache_path(owner: &str) -> Option<PathBuf> {
    Some(
        cache_base_dir()?
            .join("rest-anonymous")
            .join(format!("{}.json", owner.to_ascii_lowercase())),
    )
}

fn load_rest_cache(owner: &str, warnings: &mut Vec<String>) -> Option<RestCache> {
    let path = anonymous_cache_path(owner)?;
    if !path.exists() {
        return None;
    }
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            warnings.push(format!("无法读取匿名缓存（已忽略）：{e}"));
            return None;
        }
    };
    let cache: RestCache = match serde_json::from_str(&text) {
        Ok(c) => c,
        Err(_) => {
            warnings.push("匿名缓存格式无效（已忽略并丢弃）".to_string());
            let _ = fs::remove_file(&path);
            return None;
        }
    };
    let invalid_reason = if cache.schema != REST_CACHE_SCHEMA
        || cache.scope != "anonymous"
        || !cache.owner.eq_ignore_ascii_case(owner)
        || cache.owner_type.is_empty()
    {
        Some("匿名缓存范围/版本不匹配（已忽略并丢弃）")
    } else if cache.repos.iter().any(|r| r.is_private) {
        Some("匿名缓存包含非公开仓库数据，已拒绝使用并丢弃")
    } else if now_epoch_u64().saturating_sub(cache.saved_at) > REST_CACHE_TTL_SECS {
        Some("匿名缓存已过期（已丢弃）")
    } else {
        None
    };
    if let Some(reason) = invalid_reason {
        warnings.push(reason.to_string());
        let _ = fs::remove_file(&path);
        return None;
    }
    Some(cache)
}

fn save_rest_cache(owner: &str, cache: &RestCache, warnings: &mut Vec<String>) -> bool {
    let Some(path) = anonymous_cache_path(owner) else {
        warnings.push("无法确定匿名缓存目录，本次结果未缓存".to_string());
        return false;
    };
    if let Some(parent) = path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            warnings.push(format!("无法创建匿名缓存目录：{e}"));
            return false;
        }
    }
    let json = match serde_json::to_string_pretty(cache) {
        Ok(j) => j,
        Err(e) => {
            warnings.push(format!("匿名缓存序列化失败：{e}"));
            return false;
        }
    };
    match fs::write(&path, json) {
        Ok(_) => true,
        Err(e) => {
            warnings.push(format!("无法写入匿名缓存：{e}"));
            false
        }
    }
}

fn parse_rest_repo(item: &Value, fallback_owner: &str) -> Result<GitHubRepo, String> {
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "GitHub REST 返回的仓库缺少 name".to_string())?
        .to_string();
    let name_with_owner = item
        .get("full_name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{fallback_owner}/{name}"));
    let url = item
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let ssh_url = item
        .get("ssh_url")
        .and_then(Value::as_str)
        .map(str::to_string);
    let is_private = item
        .get("private")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_fork = item.get("fork").and_then(Value::as_bool).unwrap_or(false);
    let is_archived = item
        .get("archived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let disk_usage_kb = item
        .get("size")
        .and_then(Value::as_i64)
        .filter(|v| *v >= 0)
        .map(|v| v as u64);
    // REST repo 接口没有 isEmpty 字段：用 size==0 作为空仓初判；若 /languages 返回语言则修正为非空。
    let is_empty = disk_usage_kb.unwrap_or(0) == 0;
    let default_branch = item
        .get("default_branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let pushed_at = item
        .get("pushed_at")
        .and_then(Value::as_str)
        .map(str::to_string);
    let updated_at = item
        .get("updated_at")
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(GitHubRepo {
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
        default_branch_oid: None,
        pushed_at,
        updated_at,
        total_bytes: 0,
        top_language: None,
        languages: Vec::new(),
        languages_complete: false,
    })
}

fn parse_rest_languages(value: &Value) -> Result<Vec<RawLanguageEdge>, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "GitHub REST languages 响应不是 JSON 对象".to_string())?;
    let mut entries = Vec::new();
    for (name, bytes) in obj {
        let bytes = bytes
            .as_u64()
            .ok_or_else(|| format!("GitHub REST languages 中 {name} 的字节数无效"))?;
        if bytes == 0 {
            continue;
        }
        entries.push((name.clone(), None, bytes));
    }
    Ok(entries)
}

fn fetch_rest_account(
    client: &RestClient,
    owner: &str,
    rate_limit: &mut Option<RateLimit>,
) -> Result<(String, String), RestError> {
    match client.get(&format!("/users/{owner}")) {
        Ok((val, meta)) => {
            merge_rate_limit(rate_limit, &meta);
            let login = val
                .get("login")
                .and_then(Value::as_str)
                .unwrap_or(owner)
                .to_string();
            let typ = val
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("User")
                .to_string();
            Ok((typ, login))
        }
        Err(e) if e.is_not_found() => match client.get(&format!("/orgs/{owner}")) {
            Ok((val, meta)) => {
                merge_rate_limit(rate_limit, &meta);
                let login = val
                    .get("login")
                    .and_then(Value::as_str)
                    .unwrap_or(owner)
                    .to_string();
                Ok(("Organization".to_string(), login))
            }
            Err(e2) if e2.is_not_found() => Err(RestError::Status {
                code: 404,
                message: format!(
                    "找不到 GitHub 用户/组织 {owner}（匿名 REST 公开查询；若需访问私有仓库请配置有效凭据）"
                ),
            }),
            Err(e2) => Err(e2),
        },
        Err(e) => Err(e),
    }
}

/// 匿名 REST 公开仓库查询：用户 `/users/{owner}/repos` 或组织 `/orgs/{owner}/repos` 分页，
/// 逐仓库调用 `/repos/{owner}/{repo}/languages` 获取全部语言字节分布；
/// 限流时返回已获取的部分结果并写入匿名缓存，重跑时从缓存续查未完成仓库。
fn fetch_owner_rest(owner: &str, token_source: &'static str) -> Result<OwnerFetch, String> {
    let base = api_base_url()?;
    let client = RestClient::new(base);
    let mut warnings: Vec<String> = Vec::new();
    let loaded = load_rest_cache(owner, &mut warnings);

    let mut owner_type = String::new();
    let mut owner_login = owner.to_string();
    let mut list_complete = false;
    let mut next_page: u64 = 1;
    let mut repos: Vec<GitHubRepo> = Vec::new();
    let mut pages_fetched = 0usize;
    let mut rate_limit: Option<RateLimit> = None;
    let mut cache_hit = false;
    let mut resumed_repos = 0usize;
    let mut resumed_repo_list = false;

    if let Some(cache) = loaded {
        cache_hit = true;
        owner_type = cache.owner_type;
        owner_login = cache.owner_login;
        list_complete = cache.list_complete;
        next_page = if cache.list_complete {
            0
        } else {
            cache.next_page.max(1)
        };
        repos = cache.repos;
        resumed_repo_list = !repos.is_empty();
        resumed_repos = repos.iter().filter(|r| r.languages_complete).count();
        warnings.push(format!(
            "已加载匿名缓存：仓库 {} 个（语言已完成 {} 个，仓库列表{}）",
            repos.len(),
            resumed_repos,
            if list_complete {
                "完整"
            } else {
                "未完整，将续查"
            }
        ));
    }

    let mut seen: HashSet<String> = repos
        .iter()
        .map(|r| r.name_with_owner.to_ascii_lowercase())
        .collect();

    if owner_type.is_empty() {
        match fetch_rest_account(&client, owner, &mut rate_limit) {
            Ok((typ, login)) => {
                owner_type = typ;
                owner_login = login;
            }
            Err(e) => return Err(e.message()),
        }
    }

    let mut list_rate_limited = false;
    let mut rate_limited_message: Option<String> = None;

    if !list_complete {
        loop {
            if next_page as usize > MAX_REST_REPO_PAGES {
                warnings.push(format!(
                    "仓库分页超过上限（{MAX_REST_REPO_PAGES} 页），已中止；当前为部分结果"
                ));
                break;
            }
            let is_org = owner_type.eq_ignore_ascii_case("Organization");
            let path = if is_org {
                format!("/orgs/{owner_login}/repos?per_page=100&page={next_page}&type=public")
            } else {
                format!("/users/{owner_login}/repos?per_page=100&page={next_page}&type=owner")
            };
            match client.get(&path) {
                Ok((val, meta)) => {
                    merge_rate_limit(&mut rate_limit, &meta);
                    let arr = val
                        .as_array()
                        .ok_or_else(|| "GitHub REST 仓库列表响应不是数组".to_string())?;
                    pages_fetched += 1;
                    for item in arr {
                        if item
                            .get("private")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            warnings.push(
                                "匿名 REST 响应包含非公开仓库，已忽略（不会输出或缓存私有数据）"
                                    .to_string(),
                            );
                            continue;
                        }
                        match parse_rest_repo(item, &owner_login) {
                            Ok(repo) => {
                                if repo.is_private {
                                    continue;
                                }
                                if seen.insert(repo.name_with_owner.to_ascii_lowercase()) {
                                    repos.push(repo);
                                }
                            }
                            Err(e) => warnings.push(format!("忽略格式异常的仓库条目：{e}")),
                        }
                    }
                    let has_next = meta.link_next || arr.len() == 100;
                    if has_next {
                        next_page += 1;
                        if pages_fetched >= MAX_REST_REPO_PAGES {
                            warnings.push(format!(
                                "仓库分页达到上限（{MAX_REST_REPO_PAGES} 页），当前为部分结果"
                            ));
                            break;
                        }
                    } else {
                        list_complete = true;
                        next_page = 0;
                        break;
                    }
                }
                Err(RestError::RateLimited { message }) => {
                    if repos.is_empty() {
                        return Err(message);
                    }
                    list_rate_limited = true;
                    rate_limited_message = Some(message);
                    break;
                }
                Err(e) => {
                    if repos.is_empty() {
                        return Err(e.message());
                    }
                    warnings.push(format!(
                        "获取仓库列表失败（第 {next_page} 页）：{}；当前为部分结果，重跑将续查",
                        e.message()
                    ));
                    break;
                }
            }
        }
    }

    let languages_rate_limited = list_rate_limited;
    if languages_rate_limited && rate_limited_message.is_none() {
        rate_limited_message = Some("GitHub API 限流，未继续查询仓库语言".to_string());
    }

    if !languages_rate_limited {
        for repo in &mut repos {
            if repo.languages_complete {
                continue;
            }
            let full_name = repo.name_with_owner.clone();
            let path = format!("/repos/{full_name}/languages");
            match client.get(&path) {
                Ok((val, meta)) => {
                    merge_rate_limit(&mut rate_limit, &meta);
                    let entries = match parse_rest_languages(&val) {
                        Ok(e) => e,
                        Err(e) => {
                            warnings.push(format!("解析仓库 {full_name} 语言响应失败：{e}"));
                            continue;
                        }
                    };
                    let total: u64 = entries.iter().map(|e| e.2).sum();
                    let shares = build_language_shares(entries, total);
                    let top = shares.first().map(|l| l.name.clone());
                    let non_empty = !shares.is_empty();
                    repo.languages = shares;
                    repo.total_bytes = total;
                    repo.top_language = top;
                    repo.languages_complete = true;
                    if non_empty {
                        repo.is_empty = false;
                    }
                }
                Err(RestError::RateLimited { message }) => {
                    rate_limited_message = Some(message);
                    break;
                }
                Err(e) => {
                    warnings.push(format!(
                        "获取仓库 {full_name} 的语言失败（保持未完成）：{}",
                        e.message()
                    ));
                }
            }
        }
    }

    repos.sort_by(|a, b| {
        a.name_with_owner
            .to_ascii_lowercase()
            .cmp(&b.name_with_owner.to_ascii_lowercase())
    });

    let unfinished_repos: Vec<String> = repos
        .iter()
        .filter(|r| !r.languages_complete)
        .map(|r| r.name_with_owner.clone())
        .collect();
    let incomplete_repos = unfinished_repos.len();
    let partial = !list_complete || incomplete_repos > 0;

    let had_rate_limited = rate_limited_message.is_some();
    if let Some(msg) = rate_limited_message {
        if list_rate_limited {
            warnings.push(format!(
                "{msg}；仓库列表在第 {next_page} 页中断（已获取 {} 个仓库元数据），未完成仓库 {incomplete_repos} 个；当前为部分结果，已写入匿名缓存，重跑将续查",
                repos.len()
            ));
        } else {
            warnings.push(format!(
                "{msg}；已保留已完成的语言结果，未完成仓库 {incomplete_repos} 个（部分结果）；已写入匿名缓存，重跑将续查"
            ));
        }
    } else if incomplete_repos > 0 {
        warnings.push(format!(
            "部分结果：{incomplete_repos} 个仓库的语言数据未完成（{} 等）；已写入匿名缓存，重跑将续查",
            unfinished_repos
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("、")
        ));
    }
    if !list_complete && !list_rate_limited {
        warnings.push(format!(
            "仓库列表尚未完整（当前 {} 个仓库）；已写入匿名缓存，重跑将续查剩余分页",
            repos.len()
        ));
    }

    if let Some(rl) = &rate_limit {
        if rl.remaining == 0 {
            if !had_rate_limited {
                warnings
                    .push("GitHub API 配额已耗尽（remaining=0），后续查询可能被限流".to_string());
            }
        } else if rl.remaining <= 10 {
            warnings.push(format!(
                "GitHub 匿名 REST 配额剩余较低（remaining={}/{}）",
                rl.remaining, rl.limit
            ));
        }
    }

    let cache = RestCache {
        schema: REST_CACHE_SCHEMA,
        scope: "anonymous".to_string(),
        owner: owner.to_string(),
        owner_type: owner_type.clone(),
        owner_login: owner_login.clone(),
        list_complete,
        next_page: if list_complete { 0 } else { next_page },
        repos: repos.clone(),
        saved_at: now_epoch_u64(),
    };
    let cache_saved = save_rest_cache(owner, &cache, &mut warnings);
    let cache_info = Some(CacheInfo {
        hit: cache_hit,
        resumed_repos,
        resumed_repo_list,
        saved: cache_saved,
    });

    Ok(OwnerFetch {
        owner: owner.to_string(),
        owner_type,
        token_source,
        api: "rest",
        anonymous: true,
        public_only: true,
        pages_fetched,
        total_count: if list_complete {
            Some(repos.len() as u64)
        } else {
            None
        },
        rate_limit,
        warnings,
        repos,
        partial,
        list_complete,
        incomplete_repos,
        unfinished_repos,
        cache: cache_info,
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
    fn owner_query_filters_by_viewed_owner_not_viewer_affiliation() {
        // 回归：`affiliations` 是相对当前认证 viewer 的过滤，会让查询其他用户时结果恒为 0；
        // 必须只用 `ownerAffiliations: [OWNER]` 过滤“被查看 owner 自己拥有的仓库”。
        assert!(OWNER_REPOS_QUERY.contains("ownerAffiliations: [OWNER]"));
        assert!(!OWNER_REPOS_QUERY.contains(" affiliations: [OWNER]"));
    }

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
            languages_complete: true,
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
    fn parses_rest_repo_and_full_language_distribution() {
        let item = json!({
            "name": "demo",
            "full_name": "Octocat/Demo",
            "private": false,
            "fork": true,
            "archived": false,
            "size": 0,
            "html_url": "https://github.com/Octocat/Demo",
            "ssh_url": "git@github.com:Octocat/Demo.git",
            "default_branch": null,
            "pushed_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-02T00:00:00Z"
        });
        let mut repo = parse_rest_repo(&item, "Octocat").unwrap();
        assert_eq!(repo.normalized_key(), "github.com/octocat/demo");
        assert!(repo.is_fork);
        assert!(repo.is_empty, "size=0 初判为空仓");
        assert!(!repo.languages_complete);
        assert_eq!(repo.default_branch_oid, None);
        assert_eq!(repo.disk_usage_kb, Some(0));

        // 即使 size=0，/languages 返回了语言就修正为非空并给出全部语言占比
        let langs = parse_rest_languages(&json!({"Rust": 300, "Shell": 100, "Python": 0})).unwrap();
        let total: u64 = langs.iter().map(|e| e.2).sum();
        let shares = build_language_shares(langs, total);
        assert_eq!(total, 400);
        assert_eq!(shares.len(), 2);
        assert_eq!(shares[0].name, "Rust");
        assert_eq!(shares[0].bytes, 300);
        assert_eq!(shares[0].percent, 75.0);
        assert_eq!(shares[0].color, None);
        assert_eq!(shares[1].name, "Shell");
        assert_eq!(shares[1].percent, 25.0);
        repo.languages_complete = true;
        repo.languages = shares;
        repo.top_language = Some("Rust".into());
        repo.is_empty = false;
        assert!(!repo.is_empty);
        assert!(parse_rest_languages(&json!([])).is_err());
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
