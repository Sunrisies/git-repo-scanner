use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const SECRET_TOKEN: &str = "ghp_SECRETTOKEN123";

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
            "git-repo-scanner-{label}-{}-{nanos}-{id}",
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

/// 创建包含一次提交的仓库；设置 remote 时同时伪造已 fetch 的 origin/main（与 HEAD 同步）。
fn create_repo(base: &Path, rel: &str, remote: Option<&str>) -> (PathBuf, String) {
    let dir = base.join(rel);
    fs::create_dir_all(&dir).expect("create repo dir");
    git(&dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("file.txt"), "hello\n").expect("write file");
    git(&dir, &["add", "file.txt"]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    if let Some(remote) = remote {
        git(&dir, &["remote", "add", "origin", remote]);
        git(&dir, &["update-ref", "refs/remotes/origin/main", &head]);
        git(&dir, &["config", "branch.main.remote", "origin"]);
        git(&dir, &["config", "branch.main.merge", "refs/heads/main"]);
    }
    (dir, head)
}

fn run_cli(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_git-repo-scanner"))
        .args(args)
        .current_dir(cwd)
        .env_remove("SEARCH_ROOT")
        .output()
        .expect("failed to run git-repo-scanner")
}

fn stdout_text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

struct Fixture {
    tmp: TempDir,
    root: PathBuf,
    head_a: String,
    head_b: String,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new("fixture");
    let root = tmp.path().join("scan-root");
    fs::create_dir_all(&root).expect("create scan root");

    // a/demo：带凭据的 https 远端，同步、干净，带轻量标签与 annotated 标签
    let (dir_a, head_a) = create_repo(
        &root,
        "a/demo",
        Some(&format!("https://{SECRET_TOKEN}@github.com/acme/demo.git")),
    );
    git(&dir_a, &["tag", "v1.0.0"]);
    git(
        &dir_a,
        &["tag", "-a", "v1.0.0-ann", "-m", "annotated release"],
    );

    // b/demo：scp 形式远端（同源），领先线上 1 个提交，有未跟踪改动
    let (dir_b, _head_b1) = create_repo(&root, "b/demo", Some("git@github.com:acme/demo.git"));
    fs::write(dir_b.join("file.txt"), "hello v2\n").expect("modify file");
    git(&dir_b, &["add", "file.txt"]);
    git(&dir_b, &["commit", "-q", "-m", "second"]);
    let head_b = git(&dir_b, &["rev-parse", "HEAD"]);
    fs::write(dir_b.join("dirty.txt"), "untracked\n").expect("write untracked");

    // c/demo：不同远端但同名 demo
    create_repo(&root, "c/demo", Some("https://github.com/other/demo.git"));

    // d/other：不同仓库名
    create_repo(&root, "d/other", Some("https://github.com/acme/other.git"));

    Fixture {
        tmp,
        root,
        head_a,
        head_b,
    }
}

fn repo_by_path<'a>(repos: &'a [Value], suffix: &str) -> &'a Value {
    repos
        .iter()
        .find(|r| {
            r["path"]
                .as_str()
                .map(|p| p.replace('\\', "/").ends_with(suffix))
                .unwrap_or(false)
        })
        .unwrap_or_else(|| panic!("repo ending with {suffix} not found in {repos:?}"))
}

#[test]
fn help_and_version_are_available() {
    let tmp = TempDir::new("help");

    let help = run_cli(tmp.path(), &["--help"]);
    assert!(help.status.success(), "stderr: {}", stderr_text(&help));
    let text = stdout_text(&help);
    for needle in [
        "用法",
        "--version",
        "--format",
        "--group-by",
        "--find",
        "--dirty",
        "凭据",
    ] {
        assert!(text.contains(needle), "help missing {needle:?}:\n{text}");
    }

    let short_version = run_cli(tmp.path(), &["-V"]);
    assert!(short_version.status.success());
    let version_text = stdout_text(&short_version);
    assert!(
        version_text.starts_with("git-repo-scanner "),
        "unexpected version output: {version_text}"
    );

    let long_version = run_cli(tmp.path(), &["--version"]);
    assert_eq!(stdout_text(&long_version), version_text);
}

#[test]
fn json_scan_reports_metadata_groups_and_redacts_credentials() {
    let fx = fixture();
    let out = run_cli(
        fx.tmp.path(),
        &[
            "--format",
            "json",
            "--group-by",
            "remote",
            "--dirty",
            fx.root.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let raw = stdout_text(&out);
    assert!(
        !raw.contains(SECRET_TOKEN),
        "raw token leaked in JSON:\n{raw}"
    );
    assert!(!raw.contains("ghp_"), "token prefix leaked in JSON:\n{raw}");

    let groups: Value = serde_json::from_str(&raw).expect("stdout should be valid JSON");
    let groups = groups
        .as_array()
        .expect("top-level JSON should be an array");
    assert_eq!(groups.len(), 3, "groups: {groups:?}");

    // 同源分组：acme/demo 的两个副本合并（https 带 token 与 scp）
    let acme_group = groups
        .iter()
        .find(|g| g["key"] == "github.com/acme/demo")
        .expect("same-source group for acme/demo");
    assert_eq!(acme_group["group_by"], "remote");
    assert_eq!(acme_group["repos"].as_array().unwrap().len(), 2);
    assert_eq!(acme_group["remote_url"], "git@github.com:acme/demo.git");

    let repos = acme_group["repos"].as_array().unwrap();
    let a = repo_by_path(repos, "a/demo");
    assert_eq!(a["branch"], "main");
    assert_eq!(a["head"], fx.head_a);
    assert_eq!(a["status"], "Synced");
    assert_eq!(a["dirty"], false);
    assert_eq!(a["remote"], "https://***@github.com/acme/demo.git");
    let tags: Vec<&str> = a["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    assert_eq!(tags, vec!["v1.0.0", "v1.0.0-ann"]);

    let b = repo_by_path(repos, "b/demo");
    assert_eq!(b["branch"], "main");
    assert_eq!(b["head"], fx.head_b);
    assert_eq!(b["status"]["Diverged"]["ahead"], 1);
    assert_eq!(b["status"]["Diverged"]["behind"], 0);
    assert_eq!(b["dirty"], true);
    assert_eq!(b["remote"], "git@github.com:acme/demo.git");
    assert_eq!(b["tags"].as_array().unwrap().len(), 0);
}

#[test]
fn name_grouping_combines_same_repo_name() {
    let fx = fixture();
    let out = run_cli(
        fx.tmp.path(),
        &[
            "--format=json",
            "--group-by=name",
            fx.root.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let raw = stdout_text(&out);
    assert!(!raw.contains(SECRET_TOKEN));
    let groups: Value = serde_json::from_str(&raw).expect("valid JSON");
    let groups = groups.as_array().unwrap();
    assert_eq!(groups.len(), 2);

    let demo = groups
        .iter()
        .find(|g| g["key"] == "demo")
        .expect("same-name group demo");
    assert_eq!(demo["group_by"], "name");
    assert_eq!(demo["remote_url"], Value::Null);
    let repos = demo["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 3);
    assert!(repos.iter().all(|r| r["name"] == "demo"));

    let other = groups
        .iter()
        .find(|g| g["key"] == "other")
        .expect("other group");
    assert_eq!(other["repos"].as_array().unwrap().len(), 1);
}

#[test]
fn table_output_writes_default_json_and_redacts_credentials() {
    let fx = fixture();
    let out = run_cli(fx.tmp.path(), &["--dirty", fx.root.to_str().unwrap()]);
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let text = stdout_text(&out);
    assert!(
        !text.contains(SECRET_TOKEN),
        "token leaked in table:\n{text}"
    );
    for needle in [
        "扫描目录",
        "找到 4 个仓库",
        "Branch",
        "Diff",
        "HEAD",
        "Tags",
        "本地改动",
        "v1.0.0",
        "git@github.com:acme/demo.git",
        "已写入 repos-scan-root.json",
    ] {
        assert!(text.contains(needle), "table missing {needle:?}:\n{text}");
    }
    // HEAD 列显示短哈希
    assert!(text.contains(&fx.head_a[..7]));
    assert!(text.contains(&fx.head_b[..7]));

    let json_path = fx.tmp.path().join("repos-scan-root.json");
    let written = fs::read_to_string(&json_path).expect("default JSON file should exist");
    let parsed: Value = serde_json::from_str(&written).expect("file should be valid JSON");
    assert_eq!(parsed.as_array().unwrap().len(), 3);
}

#[test]
fn explicit_json_path_creates_parent_directories() {
    let fx = fixture();
    let out = run_cli(
        fx.tmp.path(),
        &[
            "--format",
            "json",
            "--json",
            "nested/out/repos.json",
            fx.root.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let stdout: Value = serde_json::from_str(&stdout_text(&out)).expect("stdout JSON");
    assert_eq!(stdout.as_array().unwrap().len(), 3);

    let written = fs::read_to_string(fx.tmp.path().join("nested/out/repos.json"))
        .expect("explicit JSON path should be written");
    let file_json: Value = serde_json::from_str(&written).expect("file JSON");
    assert_eq!(file_json, stdout);
    // JSON 模式且显式指定路径时不应在 cwd 额外写默认文件
    assert!(!fx.tmp.path().join("repos-scan-root.json").exists());
}

#[test]
fn find_matches_same_source_and_supports_json() {
    let fx = fixture();
    let needle = format!("https://{SECRET_TOKEN}@github.com/acme/demo.git");
    let out = run_cli(
        fx.tmp.path(),
        &[
            "--find",
            &needle,
            "--format",
            "json",
            fx.root.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let raw = stdout_text(&out);
    assert!(!raw.contains(SECRET_TOKEN), "token leaked in find:\n{raw}");
    let result: Value = serde_json::from_str(&raw).expect("find JSON");
    assert_eq!(result["address"], "https://***@github.com/acme/demo.git");
    assert_eq!(result["count"], 2);
    let repos = result["repos"].as_array().unwrap();
    assert_eq!(repos.len(), 2);
    let a = repo_by_path(repos, "a/demo");
    assert_eq!(a["head"], fx.head_a);
    assert_eq!(a["dirty"], false);
    let b = repo_by_path(repos, "b/demo");
    assert_eq!(b["dirty"], true);

    // 表格形式的 find 同样可用
    let table = run_cli(
        fx.tmp.path(),
        &[
            "--find",
            "git@github.com:acme/demo.git",
            fx.root.to_str().unwrap(),
        ],
    );
    assert!(table.status.success());
    let text = stdout_text(&table);
    for needle in [
        "仓库地址：git@github.com:acme/demo.git",
        "本地副本：2 个",
        "HEAD",
        "tags",
    ] {
        assert!(
            text.contains(needle),
            "find table missing {needle:?}:\n{text}"
        );
    }
}

#[test]
fn dirty_checks_repos_without_remote_and_reports_detached_and_invalid() {
    let tmp = TempDir::new("edge");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();

    // 无 remote 且工作区有未跟踪文件
    let (local, head) = create_repo(&root, "local", None);
    fs::write(local.join("untracked.txt"), "x").unwrap();

    // detached HEAD 仓库
    let (detached, detached_head) = create_repo(&root, "detached", None);
    git(&detached, &["checkout", "-q", "--detach"]);

    // 损坏仓库：只有空 .git 目录
    let broken = root.join("broken");
    fs::create_dir_all(broken.join(".git")).unwrap();

    let clean_out = run_cli(tmp.path(), &["--format", "json", root.to_str().unwrap()]);
    assert!(clean_out.status.success());
    let without_dirty: Value = serde_json::from_str(&stdout_text(&clean_out)).expect("valid JSON");
    let no_remote_group = without_dirty
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["remote_url"].is_null())
        .expect("group for repos without remote");
    let repos = no_remote_group["repos"].as_array().unwrap();

    let local_info = repo_by_path(repos, "/local");
    assert_eq!(local_info["status"], "NoRemote");
    assert_eq!(local_info["dirty"], Value::Null);
    assert_eq!(local_info["head"], head);

    let detached_info = repo_by_path(repos, "/detached");
    assert_eq!(detached_info["status"], "Detached");
    assert_eq!(detached_info["branch"], Value::Null);
    assert_eq!(detached_info["head"], detached_head);

    let broken_info = repo_by_path(repos, "/broken");
    assert_eq!(broken_info["status"], "Invalid");
    assert_eq!(broken_info["branch"], Value::Null);

    let dirty_out = run_cli(
        tmp.path(),
        &["--format", "json", "--dirty", root.to_str().unwrap()],
    );
    assert!(dirty_out.status.success());
    let with_dirty: Value = serde_json::from_str(&stdout_text(&dirty_out)).expect("valid JSON");
    let no_remote_group = with_dirty
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["remote_url"].is_null())
        .expect("group for repos without remote");
    let repos = no_remote_group["repos"].as_array().unwrap();
    assert_eq!(repo_by_path(repos, "/local")["dirty"], true);
    assert_eq!(repo_by_path(repos, "/detached")["dirty"], false);
    assert_eq!(repo_by_path(repos, "/broken")["dirty"], Value::Null);
}

#[test]
fn multiple_roots_merge_into_one_result() {
    let tmp = TempDir::new("multiroot");
    let root1 = tmp.path().join("root1");
    let root2 = tmp.path().join("root2");
    fs::create_dir_all(&root1).unwrap();
    fs::create_dir_all(&root2).unwrap();
    create_repo(&root1, "one/demo", Some("https://github.com/acme/demo.git"));
    create_repo(&root2, "two/demo", Some("git@github.com:acme/demo.git"));

    let out = run_cli(
        tmp.path(),
        &[
            "--format",
            "json",
            root1.to_str().unwrap(),
            root2.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let groups: Value = serde_json::from_str(&stdout_text(&out)).expect("valid JSON");
    let groups = groups.as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["repos"].as_array().unwrap().len(), 2);
    let p0 = groups[0]["repos"][0]["path"].as_str().unwrap();
    let p1 = groups[0]["repos"][1]["path"].as_str().unwrap();
    assert!(p0.contains("root1"), "unexpected path {p0}");
    assert!(p1.contains("root2"), "unexpected path {p1}");
}

#[test]
fn invalid_arguments_and_missing_roots_exit_with_code_two() {
    let tmp = TempDir::new("errors");

    let missing = run_cli(tmp.path(), &["does-not-exist"]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(stderr_text(&missing).contains("目录不存在"));

    let bad_format = run_cli(tmp.path(), &["--format", "xml", "."]);
    assert_eq!(bad_format.status.code(), Some(2));
    assert!(stderr_text(&bad_format).contains("不支持的输出格式"));

    let bad_group = run_cli(tmp.path(), &["--group-by", "hash", "."]);
    assert_eq!(bad_group.status.code(), Some(2));
    assert!(stderr_text(&bad_group).contains("不支持的分组方式"));

    let unknown = run_cli(tmp.path(), &["--nope"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(stderr_text(&unknown).contains("未知参数"));

    let missing_value = run_cli(tmp.path(), &["--json"]);
    assert_eq!(missing_value.status.code(), Some(2));
    assert!(stderr_text(&missing_value).contains("--json"));
}
