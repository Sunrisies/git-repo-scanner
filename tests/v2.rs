use serde_json::{Value, json};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const TEST_TOKEN: &str = "test-token-123-secret";

// ---------- 测试基础设施 ----------

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "git-repo-scanner-v2-{label}-{}-{nanos}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .expect("failed to spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed in {}:\nstdout: {}\nstderr: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// 初始化带一次提交的仓库，返回 HEAD。
fn init_repo(base: &Path, rel: &str, files: &[(&str, &str)]) -> (PathBuf, String) {
    let dir = base.join(rel);
    fs::create_dir_all(&dir).expect("create repo dir");
    git(&dir, &["init", "-q", "-b", "main"]);
    for (name, content) in files {
        if let Some(parent) = dir.join(name).parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(dir.join(name), content).expect("write file");
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    (dir, head)
}

fn set_remote_and_tracking(dir: &Path, remote: &str, branch: &str, tracking_oid: &str) {
    git(dir, &["remote", "add", "origin", remote]);
    git(
        dir,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            tracking_oid,
        ],
    );
    git(
        dir,
        &["config", &format!("branch.{branch}.remote"), "origin"],
    );
    git(
        dir,
        &[
            "config",
            &format!("branch.{branch}.merge"),
            &format!("refs/heads/{branch}"),
        ],
    );
}

struct HttpRequest {
    authorization: String,
    body: String,
}

#[derive(Clone)]
struct RecordedRequest {
    query: String,
    variables: Value,
    authorization: String,
}

struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl MockResponse {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.to_string(),
        }
    }

    fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: body.to_string(),
        }
    }

    fn header(mut self, key: &str, value: &str) -> Self {
        self.headers.push((key.to_string(), value.to_string()));
        self
    }
}

type Handler = dyn Fn(&RecordedRequest, &Value) -> MockResponse + Send + Sync;

struct MockServer {
    url: String,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl MockServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest, &Value) -> MockResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests2 = requests.clone();
        let handler: Arc<Handler> = Arc::new(handler);
        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let Some(req) = read_request(&mut stream) else {
                    continue;
                };
                let parsed: Value = serde_json::from_str(&req.body).unwrap_or(Value::Null);
                let variables = parsed.get("variables").cloned().unwrap_or(Value::Null);
                let query = parsed
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let recorded = RecordedRequest {
                    query: query.clone(),
                    variables: variables.clone(),
                    authorization: req.authorization.clone(),
                };
                requests2.lock().unwrap().push(recorded.clone());
                let resp = handler(&recorded, &variables);
                let mut raw = format!("HTTP/1.1 {} OK\r\n", resp.status);
                let mut has_ct = false;
                for (k, v) in &resp.headers {
                    if k.eq_ignore_ascii_case("content-type") {
                        has_ct = true;
                    }
                    raw.push_str(&format!("{k}: {v}\r\n"));
                }
                if !has_ct {
                    raw.push_str("Content-Type: application/json\r\n");
                }
                raw.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.body.len(),
                    resp.body
                ));
                let _ = stream.write_all(raw.as_bytes());
                let _ = stream.flush();
            }
        });
        Self {
            url: format!("http://{addr}/graphql"),
            addr,
            stop,
            handle: Some(handle),
            requests,
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| RecordedRequest {
                query: r.query.clone(),
                variables: r.variables.clone(),
                authorization: r.authorization.clone(),
            })
            .collect()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if buf.len() > 1024 * 1024 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let _request_line = lines.next()?;
    let mut content_length = 0usize;
    let mut authorization = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => content_length = v.trim().parse().unwrap_or(0),
                "authorization" => authorization = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    if content_length <= body.len() {
        body.truncate(content_length);
    }
    Some(HttpRequest {
        authorization,
        body: String::from_utf8_lossy(&body).to_string(),
    })
}

fn run_cli(cwd: &Path, args: &[&str], envs: &[(&str, String)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-repo-scanner"));
    cmd.args(args).current_dir(cwd).env_remove("SEARCH_ROOT");
    for key in [
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL",
    ] {
        cmd.env_remove(key);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to run git-repo-scanner")
}

fn stdout_text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn mock_env(server: &MockServer) -> Vec<(&'static str, String)> {
    vec![
        ("GITHUB_TOKEN", TEST_TOKEN.to_string()),
        ("GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL", server.url.clone()),
    ]
}

// ---------- GraphQL 夹具 ----------

#[derive(Clone)]
struct RepoFixture {
    name_with_owner: &'static str,
    private: bool,
    fork: bool,
    archived: bool,
    empty: bool,
    branch: Option<&'static str>,
    oid: Option<&'static str>,
    langs: Vec<(&'static str, u64)>,
    lang_total: Option<u64>,
    lang_more: bool,
}

impl RepoFixture {
    fn simple(name_with_owner: &'static str) -> Self {
        Self {
            name_with_owner,
            private: false,
            fork: false,
            archived: false,
            empty: false,
            branch: Some("main"),
            oid: Some("1111111111111111111111111111111111111111"),
            langs: vec![("Rust", 13)],
            lang_total: None,
            lang_more: false,
        }
    }

    fn node(&self, lang_cursor: Option<&str>) -> Value {
        let name = self.name_with_owner.rsplit('/').next().unwrap();
        let sum: u64 = self.langs.iter().map(|(_, b)| *b).sum();
        let total = self.lang_total.unwrap_or(sum);
        let edges: Vec<Value> = self
            .langs
            .iter()
            .map(|(n, b)| json!({"size": b, "node": {"name": n, "color": "#123456"}}))
            .collect();
        let default_branch_ref = match self.branch {
            Some(b) => json!({"name": b, "target": {"oid": self.oid}}),
            None => Value::Null,
        };
        json!({
            "nameWithOwner": self.name_with_owner,
            "name": name,
            "url": format!("https://github.com/{}", self.name_with_owner),
            "sshUrl": format!("git@github.com:{}.git", self.name_with_owner),
            "isPrivate": self.private,
            "isFork": self.fork,
            "isArchived": self.archived,
            "isEmpty": self.empty,
            "diskUsage": 10,
            "pushedAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-02T00:00:00Z",
            "defaultBranchRef": default_branch_ref,
            "languages": {
                "totalSize": total,
                "pageInfo": {"hasNextPage": self.lang_more, "endCursor": lang_cursor},
                "edges": edges
            }
        })
    }
}

fn owner_page(
    nodes: Vec<Value>,
    has_next: bool,
    end_cursor: Option<&str>,
    total: u64,
    remaining: u64,
) -> MockResponse {
    MockResponse::json(
        200,
        json!({
            "data": {
                "rateLimit": {"limit": 5000, "cost": 1, "remaining": remaining, "resetAt": "2026-12-21T00:00:00Z"},
                "repositoryOwner": {
                    "__typename": "User",
                    "login": "Sunrisies",
                    "repositories": {
                        "totalCount": total,
                        "pageInfo": {"hasNextPage": has_next, "endCursor": end_cursor},
                        "nodes": nodes
                    }
                }
            }
        }),
    )
}

fn languages_page(
    edges: Vec<(&'static str, u64)>,
    total: u64,
    has_next: bool,
    end_cursor: Option<&str>,
) -> MockResponse {
    let edges: Vec<Value> = edges
        .iter()
        .map(|(n, b)| json!({"size": b, "node": {"name": n, "color": "#abcdef"}}))
        .collect();
    MockResponse::json(
        200,
        json!({
            "data": {
                "repository": {
                    "languages": {
                        "totalSize": total,
                        "pageInfo": {"hasNextPage": has_next, "endCursor": end_cursor},
                        "edges": edges
                    }
                }
            }
        }),
    )
}

// ---------- languages --github ----------

#[test]
fn languages_github_paginates_aggregates_filters_and_exports_without_leaking_token() {
    let tmp = TempDir::new("gh");
    let demo = RepoFixture {
        name_with_owner: "Sunrisies/demo",
        private: true,
        langs: vec![("Rust", 750), ("Shell", 250)],
        lang_total: Some(1500),
        lang_more: true,
        ..RepoFixture::simple("Sunrisies/demo")
    };
    let empty = RepoFixture {
        name_with_owner: "Sunrisies/empty-repo",
        fork: true,
        archived: true,
        empty: true,
        branch: None,
        oid: None,
        langs: vec![],
        ..RepoFixture::simple("Sunrisies/empty-repo")
    };
    let public = RepoFixture {
        name_with_owner: "Sunrisies/public-repo",
        langs: vec![("Python", 100)],
        ..RepoFixture::simple("Sunrisies/public-repo")
    };
    let page1_nodes = vec![demo.node(Some("lang-1")), empty.node(None)];
    let page2_nodes = vec![public.node(None)];
    let server = MockServer::start(move |req, vars| {
        if req.query.contains("fragment RepoFields") {
            match vars["cursor"].as_str() {
                None => owner_page(page1_nodes.clone(), true, Some("cursor-1"), 3, 4990),
                Some("cursor-1") => owner_page(page2_nodes.clone(), false, None, 3, 4989),
                other => panic!("unexpected repo cursor: {other:?}"),
            }
        } else if req.query.contains("repository(owner") {
            assert_eq!(vars["owner"], "Sunrisies");
            assert_eq!(vars["name"], "demo");
            assert_eq!(vars["cursor"], "lang-1");
            languages_page(vec![("Go", 500)], 1500, false, None)
        } else {
            panic!("unexpected query: {}", req.query);
        }
    });

    let envs = mock_env(&server);
    let out = run_cli(
        tmp.path(),
        &["languages", "--github", "Sunrisies", "--format", "json"],
        &envs,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let text = stdout_text(&out);
    assert!(!text.contains(TEST_TOKEN), "token leaked in output");
    assert!(!text.contains("gho_") && !text.contains("ghp_"));
    let report: Value = serde_json::from_str(&text).expect("valid json");
    assert_eq!(report["command"], "languages");
    assert_eq!(report["mode"], "github");
    assert_eq!(report["owner"], "Sunrisies");
    assert_eq!(report["owner_type"], "User");
    assert_eq!(report["token_source"], "GITHUB_TOKEN");
    assert_eq!(report["fetched_repos"], 3);
    assert_eq!(report["filtered_repos"], 3);
    assert_eq!(report["pages_fetched"], 2);
    assert_eq!(report["rate_limit"]["remaining"], 4989);

    let repos = report["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 3);
    assert_eq!(repos[0]["name_with_owner"], "Sunrisies/demo");
    assert_eq!(repos[0]["is_private"], true);
    assert_eq!(repos[0]["top_language"], "Rust");
    assert_eq!(repos[0]["total_bytes"], 1500);
    let langs = repos[0]["languages"].as_array().unwrap();
    assert_eq!(langs.len(), 3);
    assert_eq!(langs[0]["name"], "Rust");
    assert_eq!(langs[0]["bytes"], 750);
    assert_eq!(langs[0]["percent"], 50.0);
    assert_eq!(langs[1]["name"], "Go");
    assert_eq!(langs[1]["bytes"], 500);
    assert_eq!(langs[1]["percent"], 33.33);
    assert_eq!(langs[2]["name"], "Shell");
    assert_eq!(langs[2]["percent"], 16.67);

    assert_eq!(repos[1]["name_with_owner"], "Sunrisies/empty-repo");
    assert_eq!(repos[1]["is_empty"], true);
    assert_eq!(repos[1]["is_fork"], true);
    assert_eq!(repos[1]["is_archived"], true);
    assert_eq!(repos[1]["languages"].as_array().unwrap().len(), 0);
    assert_eq!(repos[1]["default_branch"], Value::Null);
    assert_eq!(repos[1]["top_language"], Value::Null);

    assert_eq!(repos[2]["name_with_owner"], "Sunrisies/public-repo");
    assert_eq!(repos[2]["is_private"], false);

    let summary = &report["summary"];
    assert_eq!(summary["repos_total"], 3);
    assert_eq!(summary["public_repos"], 2);
    assert_eq!(summary["private_repos"], 1);
    assert_eq!(summary["forks"], 1);
    assert_eq!(summary["archived"], 1);
    assert_eq!(summary["empty_repos"], 1);
    assert_eq!(summary["total_bytes"], 1600);
    assert_eq!(summary["languages_total"], 4);
    let agg = summary["languages"].as_array().unwrap();
    assert_eq!(agg[0]["name"], "Rust");
    assert_eq!(agg[0]["bytes"], 750);
    assert_eq!(agg[0]["repos_count"], 1);
    assert_eq!(agg[0]["top_repos_count"], 1);

    // 请求分页游标与认证头
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for req in &requests {
        assert_eq!(req.authorization, format!("Bearer {TEST_TOKEN}"));
        if req.query.contains("fragment RepoFields") {
            // 查询任意 owner 的仓库时不得使用相对 viewer 的 affiliations 过滤
            assert!(req.query.contains("ownerAffiliations: [OWNER]"));
            assert!(!req.query.contains(" affiliations: [OWNER]"));
        }
    }
    assert_eq!(requests[0].variables["cursor"], Value::Null);
    assert_eq!(requests[1].variables["cursor"], "lang-1");
    assert_eq!(requests[2].variables["cursor"], "cursor-1");

    // --filter + --summary + CSV 文件导出
    let out2 = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "Sunrisies",
            "--filter",
            "lang=rust,visibility=private",
            "--summary",
            "--format",
            "json",
        ],
        &envs,
    );
    assert!(out2.status.success(), "stderr: {}", stderr_text(&out2));
    let filtered: Value = serde_json::from_str(&stdout_text(&out2)).unwrap();
    assert_eq!(filtered["fetched_repos"], 3);
    assert_eq!(filtered["filtered_repos"], 1);
    assert_eq!(filtered["summary_only"], true);
    assert_eq!(filtered["repos"].as_array().unwrap().len(), 0);
    assert_eq!(filtered["summary"]["repos_total"], 1);
    assert_eq!(filtered["summary"]["private_repos"], 1);

    let csv_path = tmp.path().join("out/sub/langs.csv");
    let out3 = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "Sunrisies",
            "--format",
            "csv",
            "--csv",
            csv_path.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(out3.status.success(), "stderr: {}", stderr_text(&out3));
    let csv_stdout = stdout_text(&out3);
    assert!(csv_stdout.starts_with(
        "repo,url,visibility,fork,archived,empty,default_branch,language,bytes,percent\n"
    ));
    // demo 3 行 + empty 1 行 + public 1 行 + 表头 1 行
    assert_eq!(csv_stdout.lines().count(), 6);
    assert!(csv_stdout.contains("Sunrisies/demo,https://github.com/Sunrisies/demo,private,false,false,false,main,Rust,750,50.00%"));
    assert!(csv_stdout.contains(",Go,500,33.33%"));
    assert_eq!(fs::read_to_string(&csv_path).unwrap(), csv_stdout);

    let summary_csv = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "Sunrisies",
            "--summary",
            "--format",
            "csv",
        ],
        &envs,
    );
    assert!(summary_csv.status.success());
    let sc = stdout_text(&summary_csv);
    assert!(sc.starts_with("language,bytes,percent,repos_count,top_repos_count\n"));
    assert!(sc.contains("Rust,750,46.88%,1,1"));

    // 表格输出包含汇总与口径说明
    let table = run_cli(
        tmp.path(),
        &["languages", "--github", "Sunrisies", "--summary"],
        &envs,
    );
    assert!(table.status.success(), "stderr: {}", stderr_text(&table));
    let tt = stdout_text(&table);
    assert!(tt.contains("GitHub 语言统计"));
    assert!(tt.contains("Rust"));
    assert!(tt.contains("Linguist"));
    assert!(!tt.contains(TEST_TOKEN));

    // GH_TOKEN 也可用（token 来源记录为 GH_TOKEN）
    let envs_gh = vec![
        ("GH_TOKEN", "gh-token-456".to_string()),
        ("GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL", server.url.clone()),
    ];
    let gh_out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "Sunrisies",
            "--summary",
            "--format",
            "json",
        ],
        &envs_gh,
    );
    assert!(gh_out.status.success(), "stderr: {}", stderr_text(&gh_out));
    let gh_json: Value = serde_json::from_str(&stdout_text(&gh_out)).unwrap();
    assert_eq!(gh_json["token_source"], "GH_TOKEN");
    assert!(!stdout_text(&gh_out).contains("gh-token-456"));
}

// ---------- GitHub 错误处理与脱敏 ----------

#[test]
fn github_errors_report_rate_limit_auth_and_never_leak_token() {
    let tmp = TempDir::new("errors");

    // 主配额限流（403 + remaining=0）
    let server = MockServer::start(|_req, _vars| {
        MockResponse::text(
            403,
            r#"{"message":"API rate limit exceeded for token test-token-123-secret"}"#,
        )
        .header("x-ratelimit-remaining", "0")
        .header("x-ratelimit-reset", "1700000000")
    });
    let out = run_cli(
        tmp.path(),
        &["languages", "--github", "Sunrisies"],
        &mock_env(&server),
    );
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_text(&out);
    assert!(err.contains("限流"), "stderr: {err}");
    assert!(err.contains("2023-11-14T22:13:20Z"), "stderr: {err}");
    assert!(!err.contains(TEST_TOKEN), "token leaked: {err}");
    assert!(err.contains("***"), "expected masked token in: {err}");
    // 主配额耗尽不重试
    assert_eq!(server.requests().len(), 1);

    // GraphQL 错误（RATE_LIMITED / NOT_FOUND）
    let server2 = MockServer::start(|_req, _vars| {
        MockResponse::json(
            200,
            json!({"errors": [{"type": "RATE_LIMITED", "message": "API rate limit exceeded"}]}),
        )
    });
    let out2 = run_cli(
        tmp.path(),
        &["languages", "--github", "Sunrisies"],
        &mock_env(&server2),
    );
    assert_eq!(out2.status.code(), Some(1));
    assert!(stderr_text(&out2).contains("限流"));

    let server3 = MockServer::start(|_req, _vars| {
        MockResponse::json(200, json!({"data": {"repositoryOwner": null}}))
    });
    let out3 = run_cli(
        tmp.path(),
        &["languages", "--github", "GhostOwner"],
        &mock_env(&server3),
    );
    assert_eq!(out3.status.code(), Some(1));
    let err3 = stderr_text(&out3);
    assert!(err3.contains("找不到"), "stderr: {err3}");

    let server4 = MockServer::start(|_req, _vars| {
        MockResponse::json(
            200,
            json!({"errors": [{"type": "NOT_FOUND", "message": "Could not resolve to a User with the login of 'Ghost'."}]}),
        )
    });
    let out4 = run_cli(
        tmp.path(),
        &["languages", "--github", "Ghost"],
        &mock_env(&server4),
    );
    assert_eq!(out4.status.code(), Some(1));
    assert!(stderr_text(&out4).contains("未找到"));

    // 401 认证失败，且不泄露 token
    let server5 = MockServer::start(|_req, _vars| {
        MockResponse::text(401, r#"{"message":"Bad credentials"}"#)
    });
    let out5 = run_cli(
        tmp.path(),
        &["languages", "--github", "Sunrisies"],
        &mock_env(&server5),
    );
    assert_eq!(out5.status.code(), Some(1));
    let err5 = stderr_text(&out5);
    assert!(err5.contains("认证失败"), "stderr: {err5}");
    assert!(!err5.contains(TEST_TOKEN));

    // 5xx 自动重试一次后成功
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let server6 = MockServer::start(move |_req, _vars| {
        let n = calls2.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            MockResponse::text(502, "<html>502 Bad Gateway</html>")
        } else {
            owner_page(vec![], false, None, 0, 4999)
        }
    });
    let out6 = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "Sunrisies",
            "--summary",
            "--format",
            "json",
        ],
        &mock_env(&server6),
    );
    assert!(out6.status.success(), "stderr: {}", stderr_text(&out6));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

// ---------- languages --local ----------

#[test]
fn languages_local_is_offline_reports_states_and_exports() {
    let tmp = TempDir::new("local");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();

    // ok 仓库：精确字节 Rust 13 / Markdown 7 / Shell 11
    let (ok_repo, _) = init_repo(
        &root,
        "a/ok",
        &[
            ("src/main.rs", "fn main() {}\n"),
            ("README.md", "# title"),
            ("run.sh", "echo hello\n"),
        ],
    );
    // 空仓库（无提交）
    let empty_repo = root.join("b/empty");
    fs::create_dir_all(&empty_repo).unwrap();
    git(&empty_repo, &["init", "-q", "-b", "main"]);
    // 损坏仓库
    let broken = root.join("c/broken");
    fs::create_dir_all(broken.join(".git")).unwrap();

    // 把 provider 指向不可达地址且不提供 token，验证 --local 完全离线
    let envs = vec![(
        "GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL",
        "http://127.0.0.1:1/graphql".to_string(),
    )];
    let out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--local",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let report: Value = serde_json::from_str(&stdout_text(&out)).unwrap();
    assert_eq!(report["mode"], "local");
    assert_eq!(report["offline"], true);
    assert_eq!(report["summary"]["repos_total"], 3);
    assert_eq!(report["summary"]["ok_repos"], 1);
    assert_eq!(report["summary"]["empty_repos"], 1);
    assert_eq!(report["summary"]["invalid_repos"], 1);
    // 13 + 7 + 11 = 31
    assert_eq!(report["summary"]["total_bytes"], 31);
    assert_eq!(report["summary"]["languages_total"], 3);

    let repos = report["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 3);
    // 按路径排序：a/ok, b/empty, c/broken
    let ok = &repos[0];
    assert_eq!(ok["state"], "ok");
    assert_eq!(ok["total_bytes"], 31);
    let langs = ok["languages"].as_array().unwrap();
    assert_eq!(langs[0]["name"], "Rust");
    assert_eq!(langs[0]["bytes"], 13);
    assert_eq!(langs[0]["percent"], 41.94);
    assert_eq!(langs[1]["name"], "Shell");
    assert_eq!(langs[1]["bytes"], 11);
    let md = langs.iter().find(|l| l["name"] == "Markdown").unwrap();
    assert_eq!(md["bytes"], 7);

    assert_eq!(repos[1]["state"], "empty");
    assert_eq!(repos[1]["languages"].as_array().unwrap().len(), 0);
    assert_eq!(repos[2]["state"], "invalid");
    assert_eq!(repos[2]["languages"].as_array().unwrap().len(), 0);

    let limitations: Vec<&str> = report["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        limitations
            .iter()
            .any(|l| l.contains("Linguist") && l.contains("口径"))
    );

    // --filter state=empty 与 lang=rust
    let empty_only = run_cli(
        tmp.path(),
        &[
            "languages",
            "--local",
            "--filter",
            "state=empty",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(empty_only.status.success());
    let ej: Value = serde_json::from_str(&stdout_text(&empty_only)).unwrap();
    assert_eq!(ej["repos"].as_array().unwrap().len(), 1);
    assert_eq!(ej["repos"][0]["state"], "empty");

    let rust_only = run_cli(
        tmp.path(),
        &[
            "languages",
            "--local",
            "--filter",
            "lang=rust",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(rust_only.status.success());
    let rj: Value = serde_json::from_str(&stdout_text(&rust_only)).unwrap();
    assert_eq!(rj["repos"].as_array().unwrap().len(), 1);
    assert!(rj["repos"][0]["path"].as_str().unwrap().ends_with("a/ok"));

    // --dirty 检查工作区改动
    fs::write(ok_repo.join("untracked.txt"), "x").unwrap();
    let dirty = run_cli(
        tmp.path(),
        &[
            "languages",
            "--local",
            "--dirty",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(dirty.status.success());
    let dj: Value = serde_json::from_str(&stdout_text(&dirty)).unwrap();
    assert_eq!(dj["repos"][0]["dirty"], true);

    // CSV 导出（--summary 输出语言汇总）
    let csv = run_cli(
        tmp.path(),
        &[
            "languages",
            "--local",
            "--summary",
            "--format",
            "csv",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(csv.status.success());
    let csv_text = stdout_text(&csv);
    assert!(csv_text.starts_with("language,bytes,percent,repos_count,top_repos_count\n"));
    assert!(csv_text.contains("Rust,13,41.94%,1,1"));

    // 表格输出包含口径说明，并可通过 --json/--csv/--report 同时导出文件
    let json_file = tmp.path().join("exports/local.json");
    let csv_file = tmp.path().join("exports/local.csv");
    let md_file = tmp.path().join("exports/local.md");
    let table = run_cli(
        tmp.path(),
        &[
            "languages",
            "--local",
            "--json",
            json_file.to_str().unwrap(),
            "--csv",
            csv_file.to_str().unwrap(),
            "--report",
            md_file.to_str().unwrap(),
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(table.status.success(), "stderr: {}", stderr_text(&table));
    let tt = stdout_text(&table);
    assert!(tt.contains("本地语言统计"));
    assert!(tt.contains("Linguist"));
    assert!(tt.contains("invalid"));
    assert!(tt.contains("已写入 JSON"));
    assert!(tt.contains("已写入 CSV"));
    assert!(tt.contains("已写入报告"));
    let jf: Value = serde_json::from_str(&fs::read_to_string(&json_file).unwrap()).unwrap();
    assert_eq!(jf["mode"], "local");
    assert_eq!(jf["summary"]["total_bytes"], 31);
    assert!(
        fs::read_to_string(&csv_file)
            .unwrap()
            .starts_with("path,name,branch,state,dirty,language,bytes,percent\n")
    );
    let md = fs::read_to_string(&md_file).unwrap();
    assert!(md.contains("# git-repo-scanner languages --local 报告"));
    assert!(md.contains("## 口径与限制"));
}

// ---------- missing ----------

#[test]
fn missing_matches_normalized_remotes_keeps_copies_filters_and_exports() {
    let tmp = TempDir::new("missing");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();

    let (demo_a, _) = init_repo(&root, "a/demo", &[("main.rs", "fn main() {}\n")]);
    git(
        &demo_a,
        &[
            "remote",
            "add",
            "origin",
            "https://ghp_SUPERSECRET@github.com/Sunrisies/Demo.git",
        ],
    );
    let (demo_b, _) = init_repo(&root, "b/demo-copy", &[("main.rs", "fn main() {}\n")]);
    git(
        &demo_b,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:sunrisies/demo.git",
        ],
    );
    let (other, _) = init_repo(&root, "c/other", &[("a.txt", "x\n")]);
    git(
        &other,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:someone/other.git",
        ],
    );
    let (_noremote, _) = init_repo(&root, "d/noremote", &[("a.txt", "x\n")]);
    let (lonely, _) = init_repo(&root, "e/lonely", &[("a.py", "print(1)\n")]);
    git(
        &lonely,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/Sunrisies/lonely.git",
        ],
    );

    let demo = RepoFixture {
        name_with_owner: "Sunrisies/demo",
        private: true,
        ..RepoFixture::simple("Sunrisies/demo")
    };
    let empty_missing = RepoFixture {
        name_with_owner: "Sunrisies/empty-missing",
        empty: true,
        branch: None,
        oid: None,
        langs: vec![],
        ..RepoFixture::simple("Sunrisies/empty-missing")
    };
    let lonely_fixture = RepoFixture {
        name_with_owner: "Sunrisies/lonely",
        langs: vec![("Python", 9)],
        ..RepoFixture::simple("Sunrisies/lonely")
    };
    let not_cloned = RepoFixture {
        name_with_owner: "Sunrisies/not-cloned",
        fork: true,
        langs: vec![("Rust", 10)],
        ..RepoFixture::simple("Sunrisies/not-cloned")
    };
    let nodes = vec![
        demo.node(None),
        empty_missing.node(None),
        lonely_fixture.node(None),
        not_cloned.node(None),
    ];
    let server =
        MockServer::start(move |_req, _vars| owner_page(nodes.clone(), false, None, 4, 4990));
    let envs = mock_env(&server);

    let out = run_cli(
        tmp.path(),
        &[
            "missing",
            "--github",
            "Sunrisies",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let text = stdout_text(&out);
    assert!(!text.contains("ghp_SUPERSECRET"), "secret leaked");
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["command"], "missing");
    assert_eq!(report["mode"], "github");
    assert_eq!(report["fetched_repos"], 4);
    assert_eq!(report["scope_repos"], 4);

    let summary = &report["summary"];
    assert_eq!(summary["remote_total"], 4);
    assert_eq!(summary["scope_total"], 4);
    assert_eq!(summary["missing_total"], 2);
    assert_eq!(summary["missing_public"], 2);
    assert_eq!(summary["missing_private"], 0);
    assert_eq!(summary["cloned_remotes"], 2);
    assert_eq!(summary["local_copies_total"], 3);
    assert_eq!(summary["multi_copy_remotes"], 1);
    assert_eq!(summary["other_local_repos"], 2);

    let missing = report["missing"].as_array().unwrap();
    assert_eq!(missing.len(), 2);
    assert_eq!(missing[0]["name_with_owner"], "Sunrisies/empty-missing");
    assert_eq!(missing[0]["is_empty"], true);
    assert_eq!(missing[0]["top_language"], Value::Null);
    assert_eq!(missing[1]["name_with_owner"], "Sunrisies/not-cloned");
    assert_eq!(missing[1]["is_fork"], true);
    for m in missing {
        assert!(
            m["normalized"]
                .as_str()
                .unwrap()
                .starts_with("github.com/sunrisies/")
        );
    }

    let cloned = report["cloned"].as_array().unwrap();
    assert_eq!(cloned.len(), 2);
    let demo_cloned = cloned
        .iter()
        .find(|c| c["name_with_owner"] == "Sunrisies/demo")
        .unwrap();
    assert_eq!(demo_cloned["copy_count"], 2);
    let copies = demo_cloned["copies"].as_array().unwrap();
    assert_eq!(copies.len(), 2);
    let paths: Vec<&str> = copies.iter().map(|c| c["path"].as_str().unwrap()).collect();
    assert!(paths.iter().any(|p| p.ends_with("a/demo")));
    assert!(paths.iter().any(|p| p.ends_with("b/demo-copy")));
    // 本地 remote 地址已脱敏（凭据 -> ***）
    let demo_a_copy = copies
        .iter()
        .find(|c| c["path"].as_str().unwrap().ends_with("a/demo"))
        .unwrap();
    assert_eq!(
        demo_a_copy["remote"],
        "https://***@github.com/Sunrisies/Demo.git"
    );
    assert!(
        copies
            .iter()
            .any(|c| c["remote"] == "git@github.com:sunrisies/demo.git")
    );

    let other_local = report["other_local_repos"].as_array().unwrap();
    assert_eq!(other_local.len(), 2);
    assert!(
        other_local
            .iter()
            .any(|o| o["path"].as_str().unwrap().ends_with("c/other")
                && o["remote"] == "git@github.com:someone/other.git")
    );
    assert!(
        other_local
            .iter()
            .any(|o| o["path"].as_str().unwrap().ends_with("d/noremote") && o["remote"].is_null())
    );

    // 过滤：state=missing / visibility=private / missing=false
    let missing_only = run_cli(
        tmp.path(),
        &[
            "missing",
            "--github",
            "Sunrisies",
            "--filter",
            "state=missing",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(missing_only.status.success());
    let mo: Value = serde_json::from_str(&stdout_text(&missing_only)).unwrap();
    assert_eq!(mo["scope_repos"], 2);
    assert_eq!(mo["summary"]["missing_total"], 2);
    assert_eq!(mo["summary"]["cloned_remotes"], 0);
    assert_eq!(mo["cloned"].as_array().unwrap().len(), 0);

    let private_only = run_cli(
        tmp.path(),
        &[
            "missing",
            "--github",
            "Sunrisies",
            "--filter",
            "visibility=private",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(private_only.status.success());
    let po: Value = serde_json::from_str(&stdout_text(&private_only)).unwrap();
    assert_eq!(po["scope_repos"], 1);
    assert_eq!(po["summary"]["cloned_remotes"], 1);
    assert_eq!(po["summary"]["missing_total"], 0);
    assert_eq!(po["cloned"][0]["name_with_owner"], "Sunrisies/demo");

    // --summary：不输出明细
    let summary_out = run_cli(
        tmp.path(),
        &[
            "missing",
            "--github",
            "Sunrisies",
            "--summary",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(summary_out.status.success());
    let sj: Value = serde_json::from_str(&stdout_text(&summary_out)).unwrap();
    assert_eq!(sj["summary_only"], true);
    assert_eq!(sj["missing"].as_array().unwrap().len(), 0);
    assert_eq!(sj["cloned"].as_array().unwrap().len(), 0);
    assert_eq!(sj["summary"]["missing_total"], 2);

    // CSV：detail 行覆盖 missing + cloned；summary 为 metric,value
    let csv = run_cli(
        tmp.path(),
        &[
            "missing",
            "--github",
            "Sunrisies",
            "--format",
            "csv",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(csv.status.success());
    let ct = stdout_text(&csv);
    assert!(ct.starts_with("status,repo,url,visibility,fork,archived,empty,default_branch,top_language,total_bytes,copies,local_paths,normalized\n"));
    assert_eq!(ct.lines().count(), 5);
    assert!(ct.contains("missing,Sunrisies/empty-missing"));
    assert!(ct.contains("cloned,Sunrisies/demo"));
    assert!(ct.contains("a/demo;"));
    assert!(!ct.contains("ghp_SUPERSECRET"));

    let csv_summary = run_cli(
        tmp.path(),
        &[
            "missing",
            "--github",
            "Sunrisies",
            "--summary",
            "--format",
            "csv",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(csv_summary.status.success());
    let cst = stdout_text(&csv_summary);
    assert!(cst.starts_with("metric,value\n"));
    assert!(cst.contains("missing_total,2"));

    // 表格输出（默认只读）
    let table = run_cli(
        tmp.path(),
        &["missing", "--github", "Sunrisies", root.to_str().unwrap()],
        &envs,
    );
    assert!(table.status.success());
    let tt = stdout_text(&table);
    assert!(tt.contains("未克隆仓库（2）"));
    assert!(tt.contains("已克隆（2 个远端）"));
    assert!(tt.contains("Sunrisies/not-cloned"));
    assert!(tt.contains("其他本地仓库"));
    assert!(!tt.contains("ghp_SUPERSECRET"));
}

// ---------- languages --compare ----------

#[test]
fn languages_compare_reports_language_branch_sync_and_dirty_status() {
    let tmp = TempDir::new("compare");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();

    // alpha：同步、干净、语言与远端一致；两份副本
    let (alpha1, alpha_head) = init_repo(&root, "a/alpha1", &[("main.rs", "fn main() {}\n")]);
    set_remote_and_tracking(
        &alpha1,
        "https://github.com/Sunrisies/alpha.git",
        "main",
        &alpha_head,
    );
    // 第二份副本：本地 clone 同一提交，保证远端 oid 与两份本地副本一致
    let alpha2 = root.join("a/alpha2");
    git(
        &root,
        &[
            "clone",
            "-q",
            alpha1.to_str().unwrap(),
            alpha2.to_str().unwrap(),
        ],
    );
    git(
        &alpha2,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:sunrisies/alpha.git",
        ],
    );
    git(
        &alpha2,
        &["update-ref", "refs/remotes/origin/main", &alpha_head],
    );
    git(&alpha2, &["config", "branch.main.remote", "origin"]);
    git(&alpha2, &["config", "branch.main.merge", "refs/heads/main"]);

    // beta：领先 1（本地 HEAD 比远端/tracking 多一个提交）、有未跟踪改动
    let (beta, beta_head1) = init_repo(&root, "b/beta", &[("main.rs", "fn main() {}\n")]);
    fs::write(beta.join("README.md"), "hello\n").unwrap();
    git(&beta, &["add", "README.md"]);
    git(&beta, &["commit", "-q", "-m", "second"]);
    let _beta_head2 = git(&beta, &["rev-parse", "HEAD"]);
    set_remote_and_tracking(
        &beta,
        "https://github.com/Sunrisies/beta.git",
        "main",
        &beta_head1,
    );
    fs::write(beta.join("untracked.txt"), "x").unwrap();

    // gamma：落后 1（tracking/远端领先本地 1 个提交）
    let (gamma, gamma_head1) = init_repo(&root, "c/gamma", &[("main.rs", "fn main() {}\n")]);
    fs::write(gamma.join("README.md"), "hi\n").unwrap();
    git(&gamma, &["add", "README.md"]);
    git(&gamma, &["commit", "-q", "-m", "second"]);
    let gamma_head2 = git(&gamma, &["rev-parse", "HEAD"]);
    git(&gamma, &["reset", "-q", "--hard", &gamma_head1]);
    set_remote_and_tracking(
        &gamma,
        "https://github.com/Sunrisies/gamma.git",
        "main",
        &gamma_head2,
    );

    // delta：与远端分叉（本地 1 / 远端 1）
    let (delta, delta_base) = init_repo(&root, "d/delta", &[("main.rs", "fn main() {}\n")]);
    git(&delta, &["checkout", "-q", "-b", "side"]);
    fs::write(delta.join("side.txt"), "side\n").unwrap();
    git(&delta, &["add", "side.txt"]);
    git(&delta, &["commit", "-q", "-m", "side"]);
    let side_head = git(&delta, &["rev-parse", "HEAD"]);
    git(&delta, &["checkout", "-q", "main"]);
    fs::write(delta.join("main2.txt"), "main\n").unwrap();
    git(&delta, &["add", "main2.txt"]);
    git(&delta, &["commit", "-q", "-m", "main2"]);
    assert_ne!(side_head, delta_base);
    set_remote_and_tracking(
        &delta,
        "https://github.com/Sunrisies/delta.git",
        "main",
        &side_head,
    );

    // epsilon：本地跟踪引用与远端当前提交不一致 -> unknown
    let (epsilon, epsilon_head) = init_repo(&root, "e/epsilon", &[("main.rs", "fn main() {}\n")]);
    set_remote_and_tracking(
        &epsilon,
        "https://github.com/Sunrisies/epsilon.git",
        "main",
        &epsilon_head,
    );

    // eta：本地分支与远端默认分支不同 -> branch_state=different, sync=unknown
    let (eta, eta_head) = init_repo(&root, "f/eta", &[("main.rs", "fn main() {}\n")]);
    git(&eta, &["checkout", "-q", "-b", "feature"]);
    git(
        &eta,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/Sunrisies/eta.git",
        ],
    );
    assert_eq!(git(&eta, &["rev-parse", "HEAD"]), eta_head);

    // 本地无 remote -> unmatched
    let (_none, _) = init_repo(&root, "g/none", &[("notes.txt", "hello\n")]);

    let alpha_oid = alpha_head.clone();
    let epsilon_remote_oid = "2222222222222222222222222222222222222222";
    let mut nodes: Vec<Value> = vec![
        RepoFixture {
            name_with_owner: "Sunrisies/alpha",
            langs: vec![("Rust", 13)],
            ..RepoFixture::simple("Sunrisies/alpha")
        }
        .node(None),
        RepoFixture {
            name_with_owner: "Sunrisies/beta",
            langs: vec![("Rust", 13), ("Markdown", 6)],
            ..RepoFixture::simple("Sunrisies/beta")
        }
        .node(None),
        RepoFixture {
            name_with_owner: "Sunrisies/delta",
            langs: vec![("Rust", 13)],
            ..RepoFixture::simple("Sunrisies/delta")
        }
        .node(None),
        RepoFixture {
            name_with_owner: "Sunrisies/epsilon",
            langs: vec![("Rust", 13)],
            ..RepoFixture::simple("Sunrisies/epsilon")
        }
        .node(None),
        RepoFixture {
            name_with_owner: "Sunrisies/eta",
            langs: vec![("Rust", 13)],
            ..RepoFixture::simple("Sunrisies/eta")
        }
        .node(None),
        RepoFixture {
            name_with_owner: "Sunrisies/gamma",
            langs: vec![("Rust", 13)],
            ..RepoFixture::simple("Sunrisies/gamma")
        }
        .node(None),
        RepoFixture {
            name_with_owner: "Sunrisies/zeta",
            langs: vec![("Rust", 100)],
            ..RepoFixture::simple("Sunrisies/zeta")
        }
        .node(None),
    ];
    let replace_oid = |nodes: &mut Vec<Value>, target: &str, oid: &str| {
        for n in nodes.iter_mut() {
            if n["nameWithOwner"] == target {
                n["defaultBranchRef"]["target"]["oid"] = json!(oid);
            }
        }
    };
    replace_oid(&mut nodes, "Sunrisies/alpha", &alpha_oid);
    replace_oid(&mut nodes, "Sunrisies/beta", &beta_head1);
    replace_oid(&mut nodes, "Sunrisies/delta", &side_head);
    replace_oid(&mut nodes, "Sunrisies/gamma", &gamma_head2);
    replace_oid(&mut nodes, "Sunrisies/eta", &eta_head);
    replace_oid(&mut nodes, "Sunrisies/epsilon", epsilon_remote_oid);
    replace_oid(&mut nodes, "Sunrisies/zeta", "cccc");

    let server =
        MockServer::start(move |_req, _vars| owner_page(nodes.clone(), false, None, 7, 4990));
    let envs = mock_env(&server);

    let out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "Sunrisies",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let text = stdout_text(&out);
    assert!(!text.contains(TEST_TOKEN));
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["mode"], "compare");
    assert_eq!(report["owner"], "Sunrisies");
    assert_eq!(report["fetched_repos"], 7);

    let summary = &report["summary"];
    assert_eq!(summary["local_repos"], 8);
    assert_eq!(summary["matched"], 7);
    assert_eq!(summary["unmatched"], 1);
    assert_eq!(summary["remote_only"], 1);
    assert_eq!(summary["sync"]["synced"], 2);
    assert_eq!(summary["sync"]["ahead"], 1);
    assert_eq!(summary["sync"]["behind"], 1);
    assert_eq!(summary["sync"]["diverged"], 1);
    assert_eq!(summary["sync"]["unknown"], 3);
    assert_eq!(summary["dirty"]["clean"], 7);
    assert_eq!(summary["dirty"]["dirty"], 1);
    assert_eq!(summary["dirty"]["unknown"], 0);
    assert_eq!(summary["branch"]["same"], 6);
    assert_eq!(summary["branch"]["different"], 1);
    assert_eq!(summary["branch"]["unknown"], 1);
    assert_eq!(summary["top_language"]["same"], 7);
    assert_eq!(summary["top_language"]["different"], 0);
    assert_eq!(summary["top_language"]["unknown"], 1);
    assert_eq!(summary["language_set"]["same"], 6);
    assert_eq!(summary["language_set"]["different"], 1);
    assert_eq!(summary["language_set"]["unknown"], 1);

    let rows = report["local_repos"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    let find = |suffix: &str| -> Value {
        rows.iter()
            .find(|r| r["path"].as_str().unwrap().ends_with(suffix))
            .unwrap_or_else(|| panic!("row not found: {suffix}"))
            .clone()
    };

    let a1 = find("a/alpha1");
    assert_eq!(a1["matched"], true);
    assert_eq!(a1["remote_name_with_owner"], "Sunrisies/alpha");
    assert_eq!(a1["remote_url"], "https://github.com/Sunrisies/alpha");
    assert_eq!(a1["sync"], "synced");
    assert_eq!(a1["branch_state"], "same");
    assert_eq!(a1["dirty"], false);
    assert_eq!(a1["top_language_match"], true);
    assert_eq!(a1["languages_match"], true);
    assert_eq!(a1["local_top_language"], "Rust");
    assert_eq!(a1["remote_top_language"], "Rust");
    assert_eq!(a1["match_key"], "github.com/sunrisies/alpha");

    let a2 = find("a/alpha2");
    assert_eq!(a2["matched"], true);
    assert_eq!(a2["sync"], "synced");
    assert_eq!(a2["match_key"], "github.com/sunrisies/alpha");

    let b = find("b/beta");
    assert_eq!(b["sync"], "ahead");
    assert_eq!(b["branch_state"], "same");
    assert_eq!(b["dirty"], true);
    assert_eq!(b["top_language_match"], true);
    assert_eq!(b["languages_match"], true);
    assert!(b["sync_detail"].as_str().unwrap().contains("领先"));

    let g = find("c/gamma");
    assert_eq!(g["sync"], "behind");
    assert!(g["sync_detail"].as_str().unwrap().contains("落后"));

    let d = find("d/delta");
    assert_eq!(d["sync"], "diverged");
    assert_eq!(d["languages_match"], false);
    assert_eq!(d["top_language_match"], true);

    let e = find("e/epsilon");
    assert_eq!(e["sync"], "unknown");
    assert!(e["sync_detail"].as_str().unwrap().contains("不一致"));

    let eta_row = find("f/eta");
    assert_eq!(eta_row["branch_state"], "different");
    assert_eq!(eta_row["sync"], "unknown");
    assert_eq!(eta_row["local_branch"], "feature");
    assert_eq!(eta_row["remote_default_branch"], "main");
    assert!(eta_row["sync_detail"].as_str().unwrap().contains("不同"));

    let none = find("g/none");
    assert_eq!(none["matched"], false);
    assert_eq!(none["sync"], "unknown");
    assert_eq!(none["dirty"], false);
    assert_eq!(none["local_top_language"], "Text");
    assert!(
        none["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("没有配置 remote"))
    );

    // 远端未克隆仅 zeta
    let remote_only = report["remote_only"].as_array().unwrap();
    assert_eq!(remote_only.len(), 1);
    assert_eq!(remote_only[0]["name_with_owner"], "Sunrisies/zeta");

    // 过滤：name=alpha 保留两份副本；sync=ahead 仅 beta
    let alpha_out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "Sunrisies",
            "--filter",
            "name=alpha",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(alpha_out.status.success());
    let aj: Value = serde_json::from_str(&stdout_text(&alpha_out)).unwrap();
    assert_eq!(aj["local_repos"].as_array().unwrap().len(), 2);
    assert_eq!(aj["summary"]["matched"], 2);

    let ahead_out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "Sunrisies",
            "--filter",
            "sync=ahead",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(ahead_out.status.success());
    let ahj: Value = serde_json::from_str(&stdout_text(&ahead_out)).unwrap();
    assert_eq!(ahj["local_repos"].as_array().unwrap().len(), 1);
    assert_eq!(ahj["local_repos"][0]["sync"], "ahead");

    let dirty_out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "Sunrisies",
            "--filter",
            "dirty=true",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(dirty_out.status.success());
    let dj: Value = serde_json::from_str(&stdout_text(&dirty_out)).unwrap();
    assert_eq!(dj["local_repos"].as_array().unwrap().len(), 1);
    assert!(
        dj["local_repos"][0]["path"]
            .as_str()
            .unwrap()
            .ends_with("b/beta")
    );

    // --summary：明细为空但汇总保留
    let sum_out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "Sunrisies",
            "--summary",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(sum_out.status.success());
    let sj: Value = serde_json::from_str(&stdout_text(&sum_out)).unwrap();
    assert_eq!(sj["summary_only"], true);
    assert_eq!(sj["local_repos"].as_array().unwrap().len(), 0);
    assert_eq!(sj["remote_only"].as_array().unwrap().len(), 0);
    assert_eq!(sj["summary"]["local_repos"], 8);

    // CSV 明细与摘要
    let csv_out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "Sunrisies",
            "--format",
            "csv",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(csv_out.status.success());
    let ct = stdout_text(&csv_out);
    assert!(ct.starts_with("path,name,remote,matched,local_branch,remote_default_branch,branch_state,sync,sync_detail,dirty,local_total_bytes,remote_total_bytes,local_top_language,remote_top_language,top_language_match,languages_match,local_languages,remote_languages\n"));
    assert_eq!(ct.lines().count(), 9);
    assert!(ct.contains(",ahead,"));
    assert!(ct.contains(",behind,"));
    assert!(ct.contains(",diverged,"));
    assert!(ct.contains(",unknown,"));
    assert!(ct.contains("Rust:13:100.00%"));

    let csv_sum = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "Sunrisies",
            "--summary",
            "--format",
            "csv",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(csv_sum.status.success());
    let cst = stdout_text(&csv_sum);
    assert!(cst.starts_with("metric,value\n"));
    assert!(cst.contains("sync_ahead,1"));
    assert!(cst.contains("remote_only,1"));

    // 表格输出
    let table = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "Sunrisies",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(table.status.success());
    let tt = stdout_text(&table);
    assert!(tt.contains("本地与 GitHub 远端语言/同步对比"));
    assert!(tt.contains("ahead"));
    assert!(tt.contains("unknown"));
    assert!(!tt.contains(TEST_TOKEN));
}

// ---------- CLI 参数校验 ----------

#[test]
fn new_command_arguments_are_validated_with_exit_code_two() {
    let tmp = TempDir::new("args");
    let cases: Vec<Vec<&str>> = vec![
        vec!["languages"],
        vec!["languages", "--local", "--github", "Sunrisies"],
        vec!["languages", "--compare"],
        vec!["languages", "--compare", "--github", "Sunrisies", "--local"],
        vec!["missing"],
        vec!["missing", "--github", "bad/owner"],
        vec!["--github", "Sunrisies", "."],
        vec!["--summary", "."],
        vec!["--format", "csv", "."],
        vec!["--filter", "foo=bar", "languages", "--local", "."],
        vec!["compare", "--local", "."],
    ];
    for args in cases {
        let out = run_cli(tmp.path(), &args, &[]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args {args:?} should exit 2; stdout: {} stderr: {}",
            stdout_text(&out),
            stderr_text(&out)
        );
    }
    // 合法的 help 与 --version 仍可用
    let help = run_cli(tmp.path(), &["--help"], &[]);
    assert!(help.status.success());
    let ht = stdout_text(&help);
    assert!(ht.contains("languages --github"));
    assert!(ht.contains("missing --github"));
    assert!(ht.contains("GITHUB_TOKEN"));
}
