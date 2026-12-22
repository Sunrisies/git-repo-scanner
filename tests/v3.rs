// v1.2.0：GitHub 匿名 REST 公开仓库查询端到端测试。
// 覆盖：无凭据自动匿名（不依赖 gh）、--anonymous 强制匿名、用户/组织分页、
// 每仓库全部语言字节分布、空仓、限流/部分结果/重试时间、匿名缓存续查与隔离、
// compare/missing 公开范围、已认证 GraphQL 回归（无效凭据不回退匿名）。

use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "grs-v3-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        Self(base)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    #[allow(dead_code)]
    body: String,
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

type Handler = dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync;

struct MockServer {
    base: String,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl MockServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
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
                requests2.lock().unwrap().push(req.clone());
                let resp = handler(&req);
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
            base: format!("http://{addr}"),
            addr,
            stop,
            handle: Some(handle),
            requests,
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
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

struct HttpRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    body: String,
}

fn read_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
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
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut content_length = 0usize;
    let mut authorization = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => content_length = v.trim().parse().unwrap_or(0),
                "authorization" => authorization = Some(v.trim().to_string()),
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
    let req = HttpRequest {
        method,
        path,
        authorization,
        body: String::from_utf8_lossy(&body).to_string(),
    };
    Some(RecordedRequest {
        method: req.method,
        path: req.path,
        authorization: req.authorization,
        body: req.body,
    })
}

fn run_cli(cwd: &Path, args: &[&str], envs: &[(&str, String)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_git-repo-scanner"));
    cmd.args(args).current_dir(cwd).env_remove("SEARCH_ROOT");
    for key in [
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL",
        "GIT_REPO_SCANNER_GITHUB_API_URL",
        "GIT_REPO_SCANNER_CACHE_DIR",
        "XDG_CACHE_HOME",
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

fn rest_env(server: &MockServer, cache_dir: &Path) -> Vec<(&'static str, String)> {
    vec![
        ("GIT_REPO_SCANNER_GITHUB_API_URL", server.base.clone()),
        (
            "GIT_REPO_SCANNER_CACHE_DIR",
            cache_dir.to_string_lossy().into_owned(),
        ),
    ]
}

fn repo_json(
    owner: &str,
    name: &str,
    private: bool,
    fork: bool,
    archived: bool,
    size_kb: u64,
    branch: Option<&str>,
) -> Value {
    json!({
        "id": 1,
        "name": name,
        "full_name": format!("{owner}/{name}"),
        "private": private,
        "fork": fork,
        "archived": archived,
        "html_url": format!("https://github.com/{owner}/{name}"),
        "ssh_url": format!("git@github.com:{owner}/{name}.git"),
        "clone_url": format!("https://github.com/{owner}/{name}.git"),
        "size": size_kb,
        "default_branch": branch,
        "pushed_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-02T00:00:00Z",
    })
}

fn rate_headers(resp: MockResponse, remaining: u64) -> MockResponse {
    resp.header("x-ratelimit-limit", "60")
        .header("x-ratelimit-remaining", &remaining.to_string())
        .header("x-ratelimit-reset", "1800000000")
}

// ---------- 无凭据自动匿名 + 分页 + 全语言分布 + 空仓 + 汇总/过滤/导出 ----------

#[test]
fn anonymous_rest_without_credentials_paginates_all_languages_empty_and_exports() {
    let tmp = TempDir::new("auto-anon");
    let cache_dir = tmp.path().join("cache");
    let empty_path_bin = tmp.path().join("bin");
    fs::create_dir_all(&empty_path_bin).unwrap();

    let server = MockServer::start(|req| {
        let path = req.path.as_str();
        if path == "/users/octocat" {
            assert_eq!(req.method, "GET");
            return rate_headers(
                MockResponse::json(200, json!({"login": "octocat", "type": "User"})),
                59,
            );
        }
        if path.starts_with("/users/octocat/repos?") {
            assert!(path.contains("per_page=100"));
            assert!(path.contains("type=owner"));
            if path.contains("&page=1&") {
                return rate_headers(
                    MockResponse::json(
                        200,
                        json!([
                            repo_json("octocat", "alpha", false, false, false, 12, Some("main")),
                            repo_json("octocat", "empty", false, true, true, 0, None),
                        ]),
                    )
                    .header(
                        "link",
                        "<http://127.0.0.1/users/octocat/repos?page=2>; rel=\"next\"",
                    ),
                    55,
                );
            }
            if path.contains("&page=2&") {
                return rate_headers(
                    MockResponse::json(
                        200,
                        json!([repo_json(
                            "octocat",
                            "gamma",
                            false,
                            false,
                            false,
                            3,
                            Some("trunk"),
                        )]),
                    ),
                    53,
                );
            }
            panic!("unexpected list path: {path}");
        }
        if path == "/repos/octocat/alpha/languages" {
            return rate_headers(
                MockResponse::json(200, json!({"Rust": 700, "Shell": 200, "Python": 100})),
                52,
            );
        }
        if path == "/repos/octocat/empty/languages" {
            return rate_headers(MockResponse::json(200, json!({})), 51);
        }
        if path == "/repos/octocat/gamma/languages" {
            return rate_headers(
                MockResponse::json(200, json!({"Go": 80, "Dockerfile": 20})),
                50,
            );
        }
        panic!("unexpected request: {} {}", req.method, path);
    });

    let envs = vec![
        ("GIT_REPO_SCANNER_GITHUB_API_URL", server.base.clone()),
        (
            "GIT_REPO_SCANNER_CACHE_DIR",
            cache_dir.to_string_lossy().into_owned(),
        ),
        ("PATH", empty_path_bin.to_string_lossy().into_owned()),
    ];
    let out = run_cli(
        tmp.path(),
        &["languages", "--github", "octocat", "--format", "json"],
        &envs,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let text = stdout_text(&out);
    let report: Value = serde_json::from_str(&text).expect("valid json");
    assert_eq!(report["api"], "rest");
    assert_eq!(report["anonymous"], true);
    assert_eq!(report["public_only"], true);
    assert_eq!(report["token_source"], "anonymous");
    assert_eq!(report["partial"], false);
    assert_eq!(report["list_complete"], true);
    assert_eq!(report["incomplete_repos"], 0);
    assert_eq!(report["unfinished_repos"].as_array().unwrap().len(), 0);
    assert_eq!(report["fetched_repos"], 3);
    assert_eq!(report["pages_fetched"], 2);
    assert_eq!(report["total_count"], 3);
    assert_eq!(report["owner_type"], "User");
    let cache = &report["cache"];
    assert_eq!(cache["hit"], false);
    assert_eq!(cache["saved"], true);

    let repos = report["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 3);
    // 排序：alpha, empty, gamma
    assert_eq!(repos[0]["name_with_owner"], "octocat/alpha");
    assert_eq!(repos[0]["languages_complete"], true);
    let langs = repos[0]["languages"].as_array().unwrap();
    assert_eq!(langs.len(), 3, "必须保留全部语言分布而非仅主语言");
    assert_eq!(langs[0]["name"], "Rust");
    assert_eq!(langs[0]["bytes"], 700);
    assert_eq!(langs[0]["percent"], 70.0);
    assert_eq!(langs[1]["name"], "Shell");
    assert_eq!(langs[1]["bytes"], 200);
    assert_eq!(langs[1]["percent"], 20.0);
    assert_eq!(langs[2]["name"], "Python");
    assert_eq!(langs[2]["percent"], 10.0);
    assert_eq!(repos[0]["top_language"], "Rust");
    assert_eq!(repos[0]["total_bytes"], 1000);

    assert_eq!(repos[1]["name_with_owner"], "octocat/empty");
    assert_eq!(repos[1]["is_empty"], true);
    assert_eq!(repos[1]["is_fork"], true);
    assert_eq!(repos[1]["is_archived"], true);
    assert_eq!(repos[1]["languages_complete"], true);
    assert_eq!(repos[1]["languages"].as_array().unwrap().len(), 0);
    assert_eq!(repos[1]["default_branch"], Value::Null);

    assert_eq!(repos[2]["name_with_owner"], "octocat/gamma");
    let gl = repos[2]["languages"].as_array().unwrap();
    assert_eq!(gl.len(), 2);
    assert_eq!(gl[0]["name"], "Go");
    assert_eq!(gl[0]["percent"], 80.0);
    assert_eq!(gl[1]["name"], "Dockerfile");
    assert_eq!(gl[1]["percent"], 20.0);

    let summary = &report["summary"];
    assert_eq!(summary["repos_total"], 3);
    assert_eq!(summary["public_repos"], 3);
    assert_eq!(summary["private_repos"], 0);
    assert_eq!(summary["empty_repos"], 1);
    assert_eq!(summary["total_bytes"], 1100);
    assert_eq!(summary["languages_total"], 5);

    // 请求：无 Authorization 头（匿名不发送任何凭据）
    let requests = server.requests();
    assert_eq!(requests.len(), 6); // account + 2 list pages + 3 languages
    for req in &requests {
        assert_eq!(req.authorization, None, "匿名请求不得发送 Authorization");
        assert_eq!(req.method, "GET");
    }
    let auth_cache = cache_dir.join("rest-anonymous").join("octocat.json");
    assert!(auth_cache.exists(), "匿名缓存应写入隔离目录");
    let cache_text = fs::read_to_string(&auth_cache).unwrap();
    assert!(!cache_text.contains("ghp_") && !cache_text.contains("Authorization"));
    assert!(!cache_text.contains("\"is_private\": true"));
    assert!(!cache_dir.join("rest-authenticated").exists());

    // 过滤 lang=shell：必须能匹配非主语言 Shell
    let filtered_out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--filter",
            "lang=shell,visibility=public",
            "--format",
            "json",
        ],
        &envs,
    );
    assert!(
        filtered_out.status.success(),
        "stderr: {}",
        stderr_text(&filtered_out)
    );
    let filtered: Value = serde_json::from_str(&stdout_text(&filtered_out)).unwrap();
    assert_eq!(filtered["fetched_repos"], 3);
    assert_eq!(filtered["filtered_repos"], 1);
    assert_eq!(
        filtered["repos"].as_array().unwrap()[0]["name_with_owner"],
        "octocat/alpha"
    );

    // 汇总 CSV：包含全部语言（Shell/Python/Dockerfile 不会被主语言掩盖）
    let csv_summary = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--summary",
            "--format",
            "csv",
        ],
        &envs,
    );
    assert!(csv_summary.status.success());
    let sc = stdout_text(&csv_summary);
    assert!(sc.starts_with("language,bytes,percent,repos_count,top_repos_count\n"));
    for lang in [
        "Rust,700",
        "Shell,200",
        "Python,100",
        "Go,80",
        "Dockerfile,20",
    ] {
        assert!(sc.contains(lang), "missing {lang} in summary csv:\n{sc}");
    }

    // 明细 CSV + Markdown + JSON 文件导出
    let csv_path = tmp.path().join("out/langs.csv");
    let report_path = tmp.path().join("out/langs.md");
    let json_path = tmp.path().join("out/langs.json");
    let export = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--format",
            "csv",
            "--csv",
            csv_path.to_str().unwrap(),
            "--report",
            report_path.to_str().unwrap(),
            "--json",
            json_path.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(export.status.success(), "stderr: {}", stderr_text(&export));
    let csv = stdout_text(&export);
    // alpha 3 行 + empty 1 行 + gamma 2 行 + 表头
    assert_eq!(csv.lines().count(), 7);
    assert!(csv.contains(",Rust,700,70.00%"));
    assert!(csv.contains(",Shell,200,20.00%"));
    assert!(csv.contains(",Dockerfile,20,20.00%"));
    assert_eq!(fs::read_to_string(&csv_path).unwrap(), csv);
    let md = fs::read_to_string(&report_path).unwrap();
    assert!(md.contains("REST 匿名公开"));
    assert!(md.contains("REST"));
    assert!(md.contains("完整"));
    assert!(md.contains("Shell"));
    assert!(md.contains("空仓") || md.contains("empty"));
    let json_file: Value = serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(json_file["api"], "rest");

    // 表格 summary
    let table = run_cli(
        tmp.path(),
        &["languages", "--github", "octocat", "--summary"],
        &envs,
    );
    assert!(table.status.success());
    let tt = stdout_text(&table);
    assert!(tt.contains("REST 匿名公开"));
    assert!(tt.contains("Rust"));
    assert!(tt.contains("Linguist"));
}

// ---------- --anonymous 强制不读/不发送凭据且不调用 gh ----------

#[cfg(unix)]
fn make_fake_gh(bin_dir: &Path, marker: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(bin_dir).unwrap();
    let path = bin_dir.join("gh");
    let script = format!(
        "#!/bin/sh\necho invoked > '{}'\necho ghp_SHOULD_NEVER_BE_CALLED\nexit 0\n",
        marker.display()
    );
    fs::write(&path, script).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

#[test]
fn anonymous_flag_forces_public_rest_ignores_tokens_and_gh() {
    let tmp = TempDir::new("forced-anon");
    let cache_dir = tmp.path().join("cache");
    let server = MockServer::start(|req| match req.path.as_str() {
        "/users/octocat" => MockResponse::json(200, json!({"login": "octocat", "type": "User"})),
        p if p.starts_with("/users/octocat/repos?") => MockResponse::json(
            200,
            json!([repo_json(
                "octocat",
                "alpha",
                false,
                false,
                false,
                2,
                Some("main")
            )]),
        ),
        "/repos/octocat/alpha/languages" => {
            MockResponse::json(200, json!({"Rust": 13, "Shell": 7}))
        }
        other => panic!("unexpected path: {other}"),
    });

    let mut envs = rest_env(&server, &cache_dir);
    envs.push(("GITHUB_TOKEN", "ghp_MUST_NOT_LEAK123".to_string()));
    envs.push(("GH_TOKEN", "gho_MUST_NOT_LEAK456".to_string()));
    #[cfg(unix)]
    let marker = tmp.path().join("gh-invoked");
    #[cfg(unix)]
    {
        let bin_dir = tmp.path().join("fakebin");
        make_fake_gh(&bin_dir, &marker);
        envs.push(("PATH", bin_dir.to_string_lossy().into_owned()));
    }

    let out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--anonymous",
            "--format",
            "json",
        ],
        &envs,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let text = stdout_text(&out);
    assert!(!text.contains("ghp_MUST_NOT_LEAK123"));
    assert!(!text.contains("gho_MUST_NOT_LEAK456"));
    assert!(!stderr_text(&out).contains("ghp_MUST_NOT_LEAK123"));
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["api"], "rest");
    assert_eq!(report["anonymous"], true);
    assert_eq!(report["public_only"], true);
    assert_eq!(report["token_source"], "anonymous");
    assert_eq!(report["fetched_repos"], 1);
    let langs = report["repos"][0]["languages"].as_array().unwrap();
    assert_eq!(langs.len(), 2);
    assert_eq!(langs[0]["percent"], 65.0);
    for req in server.requests() {
        assert_eq!(req.authorization, None, "强制匿名不得发送任何凭据");
    }
    #[cfg(unix)]
    assert!(!marker.exists(), "--anonymous 不得调用 gh");
}

// ---------- 组织分页（含 /users 404 -> /orgs 回退） ----------

#[test]
fn anonymous_rest_supports_organization_pagination() {
    let tmp = TempDir::new("org");
    let cache_dir = tmp.path().join("cache");
    let server = MockServer::start(|req| {
        let path = req.path.as_str();
        if path == "/users/acme-org" {
            return MockResponse::json(404, json!({"message": "Not Found"}));
        }
        if path == "/orgs/acme-org" {
            return MockResponse::json(200, json!({"login": "acme-org", "type": "Organization"}));
        }
        if path.starts_with("/orgs/acme-org/repos?") {
            assert!(path.contains("type=public"));
            if path.contains("&page=1&") {
                return MockResponse::json(
                    200,
                    json!([repo_json(
                        "acme-org",
                        "org-a",
                        false,
                        false,
                        false,
                        5,
                        Some("main")
                    )]),
                )
                .header(
                    "link",
                    "<http://127.0.0.1/orgs/acme-org/repos?page=2>; rel=\"next\"",
                );
            }
            if path.contains("&page=2&") {
                return MockResponse::json(
                    200,
                    json!([repo_json(
                        "acme-org",
                        "org-b",
                        false,
                        true,
                        false,
                        2,
                        Some("main")
                    )]),
                );
            }
            panic!("unexpected org list path {path}");
        }
        if path == "/repos/acme-org/org-a/languages" {
            return MockResponse::json(200, json!({"C": 60, "CMake": 40}));
        }
        if path == "/repos/acme-org/org-b/languages" {
            return MockResponse::json(200, json!({"Ruby": 100}));
        }
        panic!("unexpected request: {}", path);
    });
    let envs = rest_env(&server, &cache_dir);
    let out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "acme-org",
            "--anonymous",
            "--format",
            "json",
        ],
        &envs,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let report: Value = serde_json::from_str(&stdout_text(&out)).unwrap();
    assert_eq!(report["owner_type"], "Organization");
    assert_eq!(report["fetched_repos"], 2);
    assert_eq!(report["pages_fetched"], 2);
    assert_eq!(report["repos"][0]["name_with_owner"], "acme-org/org-a");
    assert_eq!(report["repos"][0]["languages"].as_array().unwrap().len(), 2);
    assert_eq!(report["repos"][1]["name_with_owner"], "acme-org/org-b");
    assert_eq!(report["repos"][1]["languages"][0]["name"], "Ruby");

    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert!(paths.iter().any(|p| p == "/users/acme-org"));
    assert!(paths.iter().any(|p| p == "/orgs/acme-org"));
    assert!(
        paths
            .iter()
            .any(|p| p.starts_with("/orgs/acme-org/repos?") && p.contains("page=2"))
    );
}

// ---------- 限流：部分结果 + 重试时间 + 缓存续查 ----------

#[test]
fn rate_limit_returns_partial_results_with_reset_time_and_cache_resumes() {
    let tmp = TempDir::new("partial");
    let cache_dir = tmp.path().join("cache");
    let beta_calls = Arc::new(AtomicUsize::new(0));
    let beta_calls2 = beta_calls.clone();
    let server = MockServer::start(move |req| {
        let path = req.path.as_str();
        match path {
            "/users/octocat" => {
                MockResponse::json(200, json!({"login": "octocat", "type": "User"}))
            }
            p if p.starts_with("/users/octocat/repos?") => MockResponse::json(
                200,
                json!([
                    repo_json("octocat", "alpha", false, false, false, 1, Some("main")),
                    repo_json("octocat", "beta", false, false, false, 1, Some("main")),
                    repo_json("octocat", "gamma", false, false, false, 1, Some("main")),
                ]),
            ),
            "/repos/octocat/alpha/languages" => {
                MockResponse::json(200, json!({"Rust": 50, "Shell": 50}))
            }
            "/repos/octocat/beta/languages" => {
                let n = beta_calls2.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    MockResponse::text(
                        403,
                        r#"{"message":"API rate limit exceeded for 127.0.0.1"}"#,
                    )
                    .header("x-ratelimit-remaining", "0")
                    .header("x-ratelimit-reset", "1700000000")
                } else {
                    MockResponse::json(200, json!({"Python": 40}))
                }
            }
            "/repos/octocat/gamma/languages" => {
                MockResponse::json(200, json!({"Go": 30, "Rust": 10}))
            }
            other => panic!("unexpected path: {other}"),
        }
    });
    let envs = rest_env(&server, &cache_dir);

    // 第一次：beta 语言请求触发主配额限流 -> 部分结果，不请求 gamma 语言
    let out1 = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--anonymous",
            "--format",
            "json",
        ],
        &envs,
    );
    assert!(out1.status.success(), "stderr: {}", stderr_text(&out1));
    let report1: Value = serde_json::from_str(&stdout_text(&out1)).unwrap();
    assert_eq!(report1["api"], "rest");
    assert_eq!(report1["partial"], true);
    assert_eq!(report1["list_complete"], true);
    assert_eq!(report1["incomplete_repos"], 2);
    assert_eq!(
        report1["unfinished_repos"],
        json!(["octocat/beta", "octocat/gamma"])
    );
    let warnings1 = report1["warnings"].to_string();
    assert!(warnings1.contains("限流"), "warnings: {warnings1}");
    assert!(
        warnings1.contains("2023-11-14T22:13:20Z"),
        "warnings missing reset time: {warnings1}"
    );
    let repos1 = report1["repos"].as_array().unwrap();
    assert_eq!(repos1[0]["languages_complete"], true);
    assert_eq!(repos1[0]["total_bytes"], 100);
    assert_eq!(repos1[1]["languages_complete"], false);
    assert_eq!(repos1[1]["languages"].as_array().unwrap().len(), 0);
    assert_eq!(repos1[2]["languages_complete"], false);
    assert_eq!(report1["summary"]["total_bytes"], 100);

    let requests_after_first = server.requests();
    let beta_requests: Vec<_> = requests_after_first
        .iter()
        .filter(|r| r.path == "/repos/octocat/beta/languages")
        .collect();
    assert_eq!(beta_requests.len(), 1, "主配额耗尽不应重试");
    assert!(
        !requests_after_first
            .iter()
            .any(|r| r.path == "/repos/octocat/gamma/languages"),
        "限流后不应继续请求剩余仓库语言"
    );
    let cache_file = cache_dir.join("rest-anonymous").join("octocat.json");
    assert!(cache_file.exists());
    let cached: Value = serde_json::from_str(&fs::read_to_string(&cache_file).unwrap()).unwrap();
    assert_eq!(cached["list_complete"], true);
    assert_eq!(cached["repos"].as_array().unwrap().len(), 3);

    // 第二次：同一缓存目录，应仅续查 beta/gamma 的语言请求
    let before_second = server.requests().len();
    let out2 = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--anonymous",
            "--format",
            "json",
        ],
        &envs,
    );
    assert!(out2.status.success(), "stderr: {}", stderr_text(&out2));
    let report2: Value = serde_json::from_str(&stdout_text(&out2)).unwrap();
    assert_eq!(report2["partial"], false);
    assert_eq!(report2["incomplete_repos"], 0);
    assert_eq!(report2["unfinished_repos"].as_array().unwrap().len(), 0);
    assert_eq!(report2["cache"]["hit"], true);
    assert_eq!(report2["cache"]["resumed_repo_list"], true);
    assert_eq!(report2["cache"]["resumed_repos"], 1);
    assert_eq!(report2["summary"]["total_bytes"], 180);
    let repos2 = report2["repos"].as_array().unwrap();
    assert_eq!(repos2[1]["name_with_owner"], "octocat/beta");
    assert_eq!(repos2[1]["languages_complete"], true);
    assert_eq!(repos2[1]["languages"][0]["name"], "Python");
    assert_eq!(repos2[2]["name_with_owner"], "octocat/gamma");
    assert_eq!(repos2[2]["languages_complete"], true);
    assert_eq!(repos2[2]["total_bytes"], 40);
    assert_eq!(repos2[2]["languages"][0]["name"], "Go");
    assert_eq!(repos2[2]["languages"][1]["percent"], 25.0);

    let second_paths: Vec<String> = server.requests()[before_second..]
        .iter()
        .map(|r| r.path.clone())
        .collect();
    assert_eq!(
        second_paths,
        vec![
            "/repos/octocat/beta/languages".to_string(),
            "/repos/octocat/gamma/languages".to_string()
        ],
        "续查不得重复获取已缓存仓库/列表"
    );
}

// ---------- 限流错误与 Retry-After 重试 ----------

#[test]
fn rest_rate_limit_errors_include_retry_time_and_respect_retry_after() {
    let tmp = TempDir::new("ratelimit");
    let cache_dir = tmp.path().join("cache");

    // 首个请求即主配额耗尽：直接报错，含 UTC 重置时间，不重试
    let server = MockServer::start(|_req| {
        MockResponse::text(
            403,
            r#"{"message":"API rate limit exceeded for anonymous"}"#,
        )
        .header("x-ratelimit-remaining", "0")
        .header("x-ratelimit-reset", "1700000000")
    });
    let envs = rest_env(&server, &cache_dir);
    let out = run_cli(
        tmp.path(),
        &["languages", "--github", "octocat", "--anonymous"],
        &envs,
    );
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_text(&out);
    assert!(err.contains("限流"), "stderr: {err}");
    assert!(err.contains("2023-11-14T22:13:20Z"), "stderr: {err}");
    assert_eq!(server.requests().len(), 1, "主配额耗尽不应重试");

    // 次级限流 retry-after=1：自动重试后成功
    let list_calls = Arc::new(AtomicUsize::new(0));
    let list_calls2 = list_calls.clone();
    let server2 = MockServer::start(move |req| {
        let path = req.path.as_str();
        if path == "/users/octocat" {
            return MockResponse::json(200, json!({"login": "octocat", "type": "User"}));
        }
        if path.starts_with("/users/octocat/repos?") {
            let n = list_calls2.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockResponse::text(
                    403,
                    r#"{"message":"You have exceeded a secondary rate limit"}"#,
                )
                .header("retry-after", "1");
            }
            return MockResponse::json(
                200,
                json!([repo_json(
                    "octocat",
                    "alpha",
                    false,
                    false,
                    false,
                    1,
                    Some("main")
                )]),
            );
        }
        if path == "/repos/octocat/alpha/languages" {
            return MockResponse::json(200, json!({"Rust": 10}));
        }
        panic!("unexpected path: {path}");
    });
    let cache2 = tmp.path().join("cache2");
    let envs2 = rest_env(&server2, &cache2);
    let out2 = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--anonymous",
            "--format",
            "json",
        ],
        &envs2,
    );
    assert!(out2.status.success(), "stderr: {}", stderr_text(&out2));
    assert_eq!(list_calls.load(Ordering::SeqCst), 2);

    // 次级限流 retry-after=30：不等待，直接报错并给出建议等待秒数
    let server3 = MockServer::start(|_req| {
        MockResponse::text(
            403,
            r#"{"message":"You have exceeded a secondary rate limit"}"#,
        )
        .header("retry-after", "30")
    });
    let cache3 = tmp.path().join("cache3");
    let envs3 = rest_env(&server3, &cache3);
    let out3 = run_cli(
        tmp.path(),
        &["languages", "--github", "octocat", "--anonymous"],
        &envs3,
    );
    assert_eq!(out3.status.code(), Some(1));
    let err3 = stderr_text(&out3);
    assert!(err3.contains("次级限流"), "stderr: {err3}");
    assert!(err3.contains("30"), "stderr: {err3}");
    assert_eq!(server3.requests().len(), 1);
}

// ---------- 认证回归：保留已认证 GraphQL，无效凭据不回退匿名 ----------

fn graphql_owner_response(include_private: bool) -> Value {
    let mut nodes = vec![json!({
        "nameWithOwner": "octocat/public",
        "name": "public",
        "url": "https://github.com/octocat/public",
        "sshUrl": "git@github.com:octocat/public.git",
        "isPrivate": false,
        "isFork": false,
        "isArchived": false,
        "isEmpty": false,
        "diskUsage": 2,
        "pushedAt": "2026-01-01T00:00:00Z",
        "updatedAt": "2026-01-02T00:00:00Z",
        "defaultBranchRef": {"name": "main", "target": {"oid": "abc123"}},
        "languages": {
            "totalSize": 20,
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "edges": [
                {"size": 15, "node": {"name": "Rust", "color": "#dea584"}},
                {"size": 5, "node": {"name": "Shell", "color": "#89e051"}}
            ]
        }
    })];
    if include_private {
        nodes.push(json!({
            "nameWithOwner": "octocat/secret",
            "name": "secret",
            "url": "https://github.com/octocat/secret",
            "sshUrl": "git@github.com:octocat/secret.git",
            "isPrivate": true,
            "isFork": false,
            "isArchived": false,
            "isEmpty": false,
            "diskUsage": 1,
            "defaultBranchRef": {"name": "main", "target": {"oid": "def456"}},
            "languages": {
                "totalSize": 10,
                "pageInfo": {"hasNextPage": false, "endCursor": null},
                "edges": [{"size": 10, "node": {"name": "Shell", "color": "#89e051"}}]
            }
        }));
    }
    json!({
        "data": {
            "rateLimit": {"limit": 5000, "cost": 1, "remaining": 4999, "resetAt": "2026-12-21T00:00:00Z"},
            "repositoryOwner": {
                "__typename": "User",
                "login": "octocat",
                "repositories": {
                    "totalCount": nodes.len(),
                    "pageInfo": {"hasNextPage": false, "endCursor": null},
                    "nodes": nodes
                }
            }
        }
    })
}

#[test]
fn authenticated_graphql_is_preserved_and_invalid_token_never_falls_back_to_anonymous() {
    let tmp = TempDir::new("auth-regression");
    let cache_dir = tmp.path().join("cache");
    let rest_calls = Arc::new(AtomicUsize::new(0));
    let rest_calls2 = rest_calls.clone();
    let server = MockServer::start(move |req| {
        if req.method == "GET" {
            rest_calls2.fetch_add(1, Ordering::SeqCst);
            return MockResponse::json(200, json!({"login": "octocat", "type": "User"}));
        }
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/graphql");
        match req.authorization.as_deref() {
            Some("Bearer bad-token") => MockResponse::text(401, r#"{"message":"Bad credentials"}"#),
            Some("Bearer good-token") => MockResponse::json(200, graphql_owner_response(true)),
            other => panic!("unexpected auth header: {other:?}"),
        }
    });
    let graphql_url = format!("{}/graphql", server.base);

    // 有 GITHUB_TOKEN：走已认证 GraphQL，可包含私有仓库，不发 REST 请求
    let envs_good = vec![
        ("GITHUB_TOKEN", "good-token".to_string()),
        ("GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL", graphql_url.clone()),
        ("GIT_REPO_SCANNER_GITHUB_API_URL", server.base.clone()),
        (
            "GIT_REPO_SCANNER_CACHE_DIR",
            cache_dir.to_string_lossy().into_owned(),
        ),
    ];
    let out = run_cli(
        tmp.path(),
        &["languages", "--github", "octocat", "--format", "json"],
        &envs_good,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let text = stdout_text(&out);
    assert!(!text.contains("good-token"));
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["api"], "graphql");
    assert_eq!(report["anonymous"], false);
    assert_eq!(report["public_only"], false);
    assert_eq!(report["token_source"], "GITHUB_TOKEN");
    assert_eq!(report["fetched_repos"], 2);
    assert_eq!(report["repos"][1]["is_private"], true);
    assert_eq!(rest_calls.load(Ordering::SeqCst), 0);
    let auth_reqs: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST")
        .collect();
    assert_eq!(auth_reqs.len(), 1);
    assert_eq!(
        auth_reqs[0].authorization.as_deref(),
        Some("Bearer good-token")
    );

    // 无效凭据必须明确认证失败，绝不静默回退匿名 REST
    let before = server.requests().len();
    let envs_bad = vec![
        ("GITHUB_TOKEN", "bad-token".to_string()),
        ("GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL", graphql_url),
        ("GIT_REPO_SCANNER_GITHUB_API_URL", server.base.clone()),
        (
            "GIT_REPO_SCANNER_CACHE_DIR",
            cache_dir.to_string_lossy().into_owned(),
        ),
    ];
    let bad = run_cli(tmp.path(), &["languages", "--github", "octocat"], &envs_bad);
    assert_eq!(bad.status.code(), Some(1));
    let err = stderr_text(&bad);
    assert!(err.contains("认证失败"), "stderr: {err}");
    assert!(!err.contains("bad-token"), "token leaked: {err}");
    let new_reqs = &server.requests()[before..];
    assert!(
        new_reqs.iter().all(|r| r.method == "POST"),
        "无效凭据不得回退匿名 REST 请求"
    );
    assert_eq!(rest_calls.load(Ordering::SeqCst), 0);

    // 强制 --anonymous 时即使有有效 token 也绝不发送 Authorization
    let anon_cache = tmp.path().join("cache-anon");
    let anon_server = MockServer::start(|req| match req.path.as_str() {
        "/users/octocat" => MockResponse::json(200, json!({"login": "octocat", "type": "User"})),
        p if p.starts_with("/users/octocat/repos?") => MockResponse::json(
            200,
            json!([repo_json(
                "octocat",
                "public",
                false,
                false,
                false,
                1,
                Some("main")
            )]),
        ),
        "/repos/octocat/public/languages" => MockResponse::json(200, json!({"Rust": 20})),
        other => panic!("unexpected path: {other}"),
    });
    let envs_force = vec![
        ("GITHUB_TOKEN", "good-token".to_string()),
        ("GIT_REPO_SCANNER_GITHUB_API_URL", anon_server.base.clone()),
        (
            "GIT_REPO_SCANNER_CACHE_DIR",
            anon_cache.to_string_lossy().into_owned(),
        ),
    ];
    let forced = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--anonymous",
            "--format",
            "json",
        ],
        &envs_force,
    );
    assert!(forced.status.success(), "stderr: {}", stderr_text(&forced));
    let forced_json: Value = serde_json::from_str(&stdout_text(&forced)).unwrap();
    assert_eq!(forced_json["api"], "rest");
    assert_eq!(forced_json["fetched_repos"], 1);
    assert_eq!(forced_json["repos"][0]["is_private"], false);
    for req in anon_server.requests() {
        assert_eq!(req.authorization, None);
    }
}

// ---------- 匿名缓存隔离：不泄露私库数据 ----------

#[test]
fn anonymous_cache_is_isolated_and_rejects_private_data() {
    let tmp = TempDir::new("cache-isolation");
    let cache_dir = tmp.path().join("cache");
    let anon_dir = cache_dir.join("rest-anonymous");
    let auth_dir = cache_dir.join("rest-authenticated");
    fs::create_dir_all(&anon_dir).unwrap();
    fs::create_dir_all(&auth_dir).unwrap();

    // 伪造已认证命名空间缓存（包含私库），匿名模式绝不应读取
    let private_repo = |name: &str| {
        json!({
            "name_with_owner": format!("octocat/{name}"),
            "name": name,
            "url": format!("https://github.com/octocat/{name}"),
            "ssh_url": null,
            "is_private": true,
            "is_fork": false,
            "is_archived": false,
            "is_empty": false,
            "disk_usage_kb": 1,
            "default_branch": "main",
            "default_branch_oid": null,
            "pushed_at": null,
            "updated_at": null,
            "total_bytes": 10,
            "top_language": "Rust",
            "languages": [{"name": "Rust", "bytes": 10, "percent": 100.0}],
            "languages_complete": true
        })
    };
    let saved_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fs::write(
        auth_dir.join("octocat.json"),
        json!({
            "schema": 1,
            "scope": "authenticated",
            "owner": "octocat",
            "owner_type": "User",
            "owner_login": "octocat",
            "list_complete": true,
            "next_page": 0,
            "repos": [private_repo("leaked-auth")],
            "saved_at": saved_at
        })
        .to_string(),
    )
    .unwrap();
    // 篡改匿名缓存：包含私库数据 -> 必须拒绝并丢弃
    fs::write(
        anon_dir.join("octocat.json"),
        json!({
            "schema": 1,
            "scope": "anonymous",
            "owner": "octocat",
            "owner_type": "User",
            "owner_login": "octocat",
            "list_complete": true,
            "next_page": 0,
            "repos": [private_repo("leaked-anon")],
            "saved_at": saved_at
        })
        .to_string(),
    )
    .unwrap();

    let server = MockServer::start(|req| match req.path.as_str() {
        "/users/octocat" => MockResponse::json(200, json!({"login": "octocat", "type": "User"})),
        p if p.starts_with("/users/octocat/repos?") => MockResponse::json(
            200,
            json!([repo_json(
                "octocat",
                "public",
                false,
                false,
                false,
                1,
                Some("main")
            )]),
        ),
        "/repos/octocat/public/languages" => MockResponse::json(200, json!({"Rust": 7})),
        other => panic!("unexpected path: {other}"),
    });
    let envs = rest_env(&server, &cache_dir);
    let out = run_cli(
        tmp.path(),
        &[
            "languages",
            "--github",
            "octocat",
            "--anonymous",
            "--format",
            "json",
        ],
        &envs,
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let text = stdout_text(&out);
    assert!(!text.contains("leaked-auth"));
    assert!(!text.contains("leaked-anon"));
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["partial"], false);
    assert_eq!(report["fetched_repos"], 1);
    assert_eq!(report["repos"][0]["name_with_owner"], "octocat/public");
    assert_eq!(report["cache"]["hit"], false);
    assert!(
        report["warnings"].to_string().contains("非公开"),
        "应提示拒绝包含私库数据的匿名缓存"
    );
    // 拒绝了伪造缓存后应重新请求 REST
    assert!(server.requests().iter().any(|r| r.path == "/users/octocat"));
    // 重写后的匿名缓存只含公开数据
    let rewritten = fs::read_to_string(anon_dir.join("octocat.json")).unwrap();
    assert!(!rewritten.contains("leaked-anon"));
    assert!(!rewritten.contains("\"is_private\": true"));
    // 已认证命名空间文件未被匿名流程改动
    let auth_text = fs::read_to_string(auth_dir.join("octocat.json")).unwrap();
    assert!(auth_text.contains("leaked-auth"));
}

// ---------- compare / missing 公开范围 ----------

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn init_repo(base: &Path, rel: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = base.join(rel);
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    for (name, content) in files {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, content).unwrap();
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    dir
}

#[test]
fn anonymous_compare_and_missing_only_cover_public_repos() {
    let tmp = TempDir::new("public-scope");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let (alpha, _) = (
        init_repo(&root, "a/alpha", &[("main.rs", "fn main() {}\n")]),
        0,
    );
    git(
        &alpha,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/octocat/alpha.git",
        ],
    );
    let secret = init_repo(&root, "b/secret", &[("main.rs", "fn main() {}\n")]);
    git(
        &secret,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/octocat/secret.git",
        ],
    );

    let cache_dir = tmp.path().join("cache");
    let server = MockServer::start(|req| {
        let path = req.path.as_str();
        if path == "/users/octocat" {
            return MockResponse::json(200, json!({"login": "octocat", "type": "User"}));
        }
        if path.starts_with("/users/octocat/repos?") {
            return MockResponse::json(
                200,
                json!([
                    repo_json("octocat", "alpha", false, false, false, 1, Some("main")),
                    // 即使响应中混入私库，也必须被忽略且不得泄露
                    repo_json("octocat", "secret", true, false, false, 1, Some("main")),
                    repo_json("octocat", "not-cloned", false, true, false, 1, Some("main")),
                ]),
            );
        }
        if path == "/repos/octocat/alpha/languages" {
            return MockResponse::json(200, json!({"Rust": 13}));
        }
        if path == "/repos/octocat/not-cloned/languages" {
            return MockResponse::json(200, json!({"Go": 5, "Shell": 5}));
        }
        if path == "/repos/octocat/secret/languages" {
            panic!("匿名模式不得请求私库语言");
        }
        panic!("unexpected path {path}");
    });
    let envs = rest_env(&server, &cache_dir);

    // compare：只包含公开仓库，私库不出现在 remote_only / 匹配结果 / 输出中
    let compare = run_cli(
        tmp.path(),
        &[
            "languages",
            "--compare",
            "--github",
            "octocat",
            "--anonymous",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(
        compare.status.success(),
        "stderr: {}",
        stderr_text(&compare)
    );
    let ctext = stdout_text(&compare);
    assert!(
        !ctext.contains("\"is_private\": true"),
        "私库数据不应出现在 compare 输出"
    );
    let creport: Value = serde_json::from_str(&ctext).unwrap();
    assert_eq!(creport["api"], "rest");
    assert_eq!(creport["anonymous"], true);
    assert_eq!(creport["public_only"], true);
    assert_eq!(creport["fetched_repos"], 2);
    let remote_only = creport["remote_only"].as_array().unwrap();
    assert_eq!(remote_only.len(), 1);
    assert_eq!(remote_only[0]["name_with_owner"], "octocat/not-cloned");
    assert_eq!(remote_only[0]["private"], Value::Null);
    let rows = creport["local_repos"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let alpha_row = rows.iter().find(|r| r["local_name"] == "alpha").unwrap();
    assert_eq!(alpha_row["matched"], true);
    assert_eq!(alpha_row["remote_name_with_owner"], "octocat/alpha");
    assert_eq!(alpha_row["languages_match"], true);
    assert_eq!(alpha_row["remote_languages"].as_array().unwrap().len(), 1);
    // REST 无默认分支 OID -> sync unknown
    assert_eq!(alpha_row["sync"], "unknown");
    let secret_row = rows.iter().find(|r| r["local_name"] == "secret").unwrap();
    assert_eq!(secret_row["matched"], false);
    assert_eq!(secret_row["remote_name_with_owner"], Value::Null);

    // missing：公开范围（私库不进入 missing / cloned / 缓存）
    let missing = run_cli(
        tmp.path(),
        &[
            "missing",
            "--github",
            "octocat",
            "--anonymous",
            "--format",
            "json",
            root.to_str().unwrap(),
        ],
        &envs,
    );
    assert!(
        missing.status.success(),
        "stderr: {}",
        stderr_text(&missing)
    );
    let mtext = stdout_text(&missing);
    assert!(
        !mtext.contains("\"is_private\": true"),
        "私库数据不应出现在 missing 输出"
    );
    let mreport: Value = serde_json::from_str(&mtext).unwrap();
    assert_eq!(mreport["api"], "rest");
    assert_eq!(mreport["anonymous"], true);
    assert_eq!(mreport["public_only"], true);
    assert_eq!(mreport["fetched_repos"], 2);
    assert_eq!(mreport["summary"]["missing_total"], 1);
    assert_eq!(mreport["summary"]["missing_public"], 1);
    assert_eq!(mreport["summary"]["missing_private"], 0);
    assert_eq!(mreport["summary"]["cloned_remotes"], 1);
    let missing_repos = mreport["missing"].as_array().unwrap();
    assert_eq!(missing_repos.len(), 1);
    assert_eq!(missing_repos[0]["name_with_owner"], "octocat/not-cloned");
    assert_eq!(missing_repos[0]["is_private"], false);
    let cloned = mreport["cloned"].as_array().unwrap();
    assert_eq!(cloned.len(), 1);
    assert_eq!(cloned[0]["name_with_owner"], "octocat/alpha");
    assert_eq!(cloned[0]["copy_count"], 1);
    // 私库本地副本应进入 other_local_repos（因为不在公开范围）
    let other = mreport["other_local_repos"].as_array().unwrap();
    assert!(other.iter().any(|o| o["name"] == "secret"));
    // 缓存中也不存在私库名称
    let cache_file = cache_dir.join("rest-anonymous").join("octocat.json");
    let cache_text = fs::read_to_string(&cache_file).unwrap();
    assert!(!cache_text.contains("octocat/secret"));
    let _ = HashMap::<String, String>::new();
}
