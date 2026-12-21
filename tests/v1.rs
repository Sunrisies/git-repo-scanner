use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const SECRET_TOKEN: &str = "ghp_V1SECRETTOKEN";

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
            "git-repo-scanner-v1-{label}-{}-{nanos}-{id}",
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

fn git_raw(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .expect("failed to spawn git");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn write_commit(dir: &Path, name: &str, content: &str, msg: &str) -> String {
    fs::write(dir.join(name), content).expect("write file");
    git(dir, &["add", name]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

fn init_repo(dir: &Path) -> String {
    fs::create_dir_all(dir).expect("create repo dir");
    git(dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("file.txt"), "hello\n").expect("write file");
    git(dir, &["add", "file.txt"]);
    git(dir, &["commit", "-q", "-m", "init"]);
    git(dir, &["rev-parse", "HEAD"])
}

fn set_tracking(dir: &Path, remote: &str, head: &str) {
    git(dir, &["remote", "add", "origin", remote]);
    git(dir, &["update-ref", "refs/remotes/origin/main", head]);
    git(dir, &["config", "branch.main.remote", "origin"]);
    git(dir, &["config", "branch.main.merge", "refs/heads/main"]);
}

fn set_tracking_branch(dir: &Path, branch: &str, head: &str) {
    git(
        dir,
        &["update-ref", &format!("refs/remotes/origin/{branch}"), head],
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

/// 创建提交后再配置 remote 与同步的 origin/main，保证工作区干净且与上游一致。
fn create_synced_repo(
    base: &Path,
    rel: &str,
    remote: &str,
    files: &[(&str, &[u8])],
) -> (PathBuf, String) {
    let dir = base.join(rel);
    fs::create_dir_all(&dir).expect("create repo dir");
    git(&dir, &["init", "-q", "-b", "main"]);
    if files.is_empty() {
        fs::write(dir.join("file.txt"), "hello\n").unwrap();
        git(&dir, &["add", "file.txt"]);
    } else {
        for (name, data) in files {
            if let Some(parent) = dir.join(name).parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(dir.join(name), data).unwrap();
        }
        git(&dir, &["add", "."]);
    }
    git(&dir, &["commit", "-q", "-m", "init"]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    set_tracking(&dir, remote, &head);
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

fn repo_by_suffix<'a>(repos: &'a [Value], suffix: &str) -> &'a Value {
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
fn compare_reports_relations_metadata_and_redaction() {
    let tmp = TempDir::new("compare");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let remote_secret = format!("https://{SECRET_TOKEN}@github.com/acme/app.git");

    // same
    create_synced_repo(&root, "same", &remote_secret, &[]);

    // ahead + local-only branch + unpushed commit
    let (ahead_dir, c1) = create_synced_repo(&root, "ahead", "git@github.com:acme/app.git", &[]);
    let c2 = write_commit(&ahead_dir, "ahead.txt", "ahead\n", "ahead");
    git(&ahead_dir, &["branch", "feature", &c2]);
    assert_ne!(c1, c2);

    // behind: origin/main advances while local main stays at c1
    let (behind_dir, _b1) =
        create_synced_repo(&root, "behind", "https://github.com/acme/app.git", &[]);
    git(&behind_dir, &["branch", "tmp-upstream"]);
    git(&behind_dir, &["checkout", "-q", "tmp-upstream"]);
    let behind_up = write_commit(&behind_dir, "up.txt", "up\n", "upstream commit");
    git(&behind_dir, &["checkout", "-q", "main"]);
    git(
        &behind_dir,
        &["update-ref", "refs/remotes/origin/main", &behind_up],
    );
    git(&behind_dir, &["branch", "-D", "-q", "tmp-upstream"]);

    // diverged: local and upstream each have one unique commit from common base
    let (div_dir, base) =
        create_synced_repo(&root, "diverged", "https://github.com/acme/app.git", &[]);
    let _local_div = write_commit(&div_dir, "local.txt", "local\n", "local commit");
    git(&div_dir, &["branch", "tmp-upstream", &base]);
    git(&div_dir, &["checkout", "-q", "tmp-upstream"]);
    let up_div = write_commit(&div_dir, "remote.txt", "remote\n", "remote commit");
    git(&div_dir, &["checkout", "-q", "main"]);
    git(
        &div_dir,
        &["update-ref", "refs/remotes/origin/main", &up_div],
    );
    git(&div_dir, &["branch", "-D", "-q", "tmp-upstream"]);

    // upstream ref missing (configured but not fetched)
    let missing_dir = root.join("missing");
    let missing_head = init_repo(&missing_dir);
    git(
        &missing_dir,
        &["remote", "add", "origin", "https://github.com/acme/app.git"],
    );
    git(&missing_dir, &["config", "branch.main.remote", "origin"]);
    git(
        &missing_dir,
        &["config", "branch.main.merge", "refs/heads/main"],
    );

    // detached HEAD
    let (detached_dir, _dhead) =
        create_synced_repo(&root, "detached", "https://github.com/acme/app.git", &[]);
    git(&detached_dir, &["checkout", "-q", "--detach"]);

    // upstream stale: branch 配置指向与主 remote 非同源的 fork
    let stale_dir = root.join("stale");
    let stale_head = init_repo(&stale_dir);
    git(
        &stale_dir,
        &["remote", "add", "origin", "https://github.com/acme/app.git"],
    );
    git(
        &stale_dir,
        &["remote", "add", "fork", "https://github.com/other/app.git"],
    );
    git(
        &stale_dir,
        &["update-ref", "refs/remotes/origin/main", &stale_head],
    );
    git(
        &stale_dir,
        &["update-ref", "refs/remotes/fork/main", &stale_head],
    );
    git(&stale_dir, &["config", "branch.main.remote", "fork"]);
    git(
        &stale_dir,
        &["config", "branch.main.merge", "refs/heads/main"],
    );

    // shallow clone (outside source, inside scanned root)
    let source = tmp.path().join("source");
    init_repo(&source);
    write_commit(&source, "second.txt", "second\n", "second");
    let shallow_dir = root.join("shallow");
    let url = format!("file://{}", source.display());
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            "--depth",
            "1",
            &url,
            shallow_dir.to_str().unwrap(),
        ],
    );
    write_commit(&shallow_dir, "local.txt", "local\n", "local shallow commit");

    let report_path = tmp.path().join("reports/compare.md");
    let out = run_cli(
        tmp.path(),
        &[
            "compare",
            "--format",
            "json",
            "--report",
            report_path.to_str().unwrap(),
            root.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let raw = stdout_text(&out);
    assert!(!raw.contains(SECRET_TOKEN), "secret leaked:\n{raw}");
    let report: Value = serde_json::from_str(&raw).expect("valid compare JSON");
    assert_eq!(report["command"], "compare");
    assert_eq!(report["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["offline"], true);
    assert_eq!(report["summary"]["total"], 8);
    assert_eq!(report["summary"]["same"], 1);
    assert_eq!(report["summary"]["ahead"], 1);
    assert_eq!(report["summary"]["behind"], 1);
    assert_eq!(report["summary"]["diverged"], 1);
    assert_eq!(report["summary"]["unknown"], 4);
    assert_eq!(report["summary"]["shallow_repos"], 1);
    assert_eq!(report["summary"]["objects_not_shared_groups"], 1);
    assert!(report["summary"]["unpushed_commits"].as_u64().unwrap() >= 3);
    assert!(report["summary"]["local_only_branches"].as_u64().unwrap() >= 2);
    assert_eq!(report["summary"]["upstream_missing"], 1);
    assert_eq!(report["summary"]["upstream_stale"], 1);
    assert!(
        report["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().unwrap().contains("离线"))
    );

    let repos = report["repos"].as_array().unwrap();
    let same = repo_by_suffix(repos, "/same");
    assert_eq!(same["relation"], "same");
    assert_eq!(same["ahead"], 0);
    assert_eq!(same["behind"], 0);
    assert_eq!(same["upstream"]["state"], "ok");
    assert_eq!(same["remote"], "https://***@github.com/acme/app.git");
    assert_eq!(same["objects_shared_with_same_source"], false);
    assert!(
        same["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "objects_not_shared_with_same_source")
    );

    let ahead = repo_by_suffix(repos, "/ahead");
    assert_eq!(ahead["relation"], "ahead");
    assert_eq!(ahead["ahead"], 1);
    assert_eq!(ahead["behind"], 0);
    assert_eq!(ahead["unpushed_count"], 1);
    assert!(
        ahead["unpushed_commits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == c2.as_str())
    );
    assert!(
        ahead["local_only_branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "feature")
    );

    let behind = repo_by_suffix(repos, "/behind");
    assert_eq!(behind["relation"], "behind");
    assert_eq!(behind["ahead"], 0);
    assert_eq!(behind["behind"], 1);
    assert_eq!(behind["unpushed_count"], 0);

    let diverged = repo_by_suffix(repos, "/diverged");
    assert_eq!(diverged["relation"], "diverged");
    assert_eq!(diverged["ahead"], 1);
    assert_eq!(diverged["behind"], 1);
    assert!(!diverged["merge_base"].is_null());

    let missing = repo_by_suffix(repos, "/missing");
    assert_eq!(missing["relation"], "unknown");
    assert_eq!(missing["upstream"]["state"], "missing_ref");
    assert_eq!(missing["upstream"]["exists"], false);
    assert_eq!(missing["unpushed_count"], 1);
    assert!(
        missing["local_only_branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "main")
    );
    assert!(
        missing["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "upstream_missing_ref")
    );
    assert_eq!(missing["head"], missing_head);

    let detached = repo_by_suffix(repos, "/detached");
    assert_eq!(detached["relation"], "unknown");
    assert_eq!(detached["branch"], Value::Null);
    assert_eq!(detached["upstream"]["state"], "detached");

    let stale = repo_by_suffix(repos, "/stale");
    assert_eq!(stale["relation"], "unknown");
    assert_eq!(stale["upstream"]["state"], "stale");
    assert_eq!(stale["upstream"]["same_source"], false);
    assert!(
        stale["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "upstream_not_same_source")
    );

    let shallow = repo_by_suffix(repos, "/shallow");
    assert_eq!(shallow["shallow"], true);
    assert_eq!(shallow["relation"], "unknown");
    assert_eq!(shallow["unpushed_count"], Value::Null);
    assert!(
        shallow["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "shallow_clone")
    );
    assert!(
        shallow["limitations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "unpushed_unknown_shallow")
    );

    let md = fs::read_to_string(&report_path).expect("report should exist");
    assert!(md.contains("# git-repo-scanner compare 报告"));
    assert!(md.contains("## 局限说明"));
    assert!(!md.contains(SECRET_TOKEN));

    let table = run_cli(tmp.path(), &["compare", root.to_str().unwrap()]);
    assert!(table.status.success());
    let table_text = stdout_text(&table);
    for needle in ["关系", "相同", "领先", "落后", "分叉", "未知", "对象未共享"] {
        assert!(
            table_text.contains(needle),
            "compare table missing {needle:?}:\n{table_text}"
        );
    }
}

#[test]
fn doctor_assesses_risk_conservatively_and_rescan_verifies() {
    let tmp = TempDir::new("doctor");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();

    // low-risk clean synced repo
    create_synced_repo(
        &root,
        "clean",
        &format!("https://{SECRET_TOKEN}@github.com/acme/clean.git"),
        &[],
    );

    // dirty repo: staged + unstaged + untracked + ignored
    let dirty_dir = root.join("dirty");
    fs::create_dir_all(&dirty_dir).unwrap();
    git(&dirty_dir, &["init", "-q", "-b", "main"]);
    fs::write(dirty_dir.join("file.txt"), "v1\n").unwrap();
    fs::write(dirty_dir.join(".gitignore"), "*.log\n").unwrap();
    git(&dirty_dir, &["add", "."]);
    git(&dirty_dir, &["commit", "-q", "-m", "init"]);
    let dirty_head = git(&dirty_dir, &["rev-parse", "HEAD"]);
    set_tracking(&dirty_dir, "https://github.com/acme/dirty.git", &dirty_head);
    fs::write(dirty_dir.join("file.txt"), "v2\n").unwrap();
    fs::write(dirty_dir.join("staged.txt"), "staged\n").unwrap();
    git(&dirty_dir, &["add", "staged.txt"]);
    fs::write(dirty_dir.join("untracked.txt"), "untracked\n").unwrap();
    fs::write(dirty_dir.join("ignored.log"), "ignored\n").unwrap();

    // stashed repo
    let (stash_dir, _) =
        create_synced_repo(&root, "stashed", "https://github.com/acme/stashed.git", &[]);
    fs::write(stash_dir.join("file.txt"), "stash me\n").unwrap();
    git(&stash_dir, &["stash", "push", "-q", "-m", "wip"]);

    // unique commit repo
    let (unique_dir, _) =
        create_synced_repo(&root, "unique", "https://github.com/acme/unique.git", &[]);
    write_commit(&unique_dir, "extra.txt", "extra\n", "extra");

    // shared worktree repo
    let (wtbase, _) = create_synced_repo(&root, "wtbase", "https://github.com/acme/wt.git", &[]);
    let wtlinked = root.join("wtlinked");
    git(
        &wtbase,
        &[
            "worktree",
            "add",
            "-q",
            wtlinked.to_str().unwrap(),
            "-b",
            "wtlinked",
        ],
    );
    let wt_head = git(&wtlinked, &["rev-parse", "HEAD"]);
    set_tracking_branch(&wtlinked, "wtlinked", &wt_head);

    // submodule parent
    let subsrc = tmp.path().join("subsrc");
    init_repo(&subsrc);
    let parent = root.join("subparent");
    fs::create_dir_all(&parent).unwrap();
    git(&parent, &["init", "-q", "-b", "main"]);
    fs::write(parent.join("file.txt"), "parent\n").unwrap();
    git(&parent, &["add", "file.txt"]);
    git(&parent, &["commit", "-q", "-m", "init"]);
    let subsrc_abs = subsrc.canonicalize().unwrap();
    git(
        &parent,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            subsrc_abs.to_str().unwrap(),
            "sub",
        ],
    );
    git(&parent, &["commit", "-q", "-m", "add submodule"]);
    let parent_head = git(&parent, &["rev-parse", "HEAD"]);
    set_tracking(
        &parent,
        "https://github.com/acme/subparent.git",
        &parent_head,
    );

    // invalid repo
    let broken = root.join("broken");
    fs::create_dir_all(broken.join(".git")).unwrap();

    // shallow clone
    let shallow_source = tmp.path().join("shallow-source");
    init_repo(&shallow_source);
    write_commit(&shallow_source, "second.txt", "second\n", "second");
    let shallow_dir = root.join("shallow");
    let url = format!("file://{}", shallow_source.display());
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            "--depth",
            "1",
            &url,
            shallow_dir.to_str().unwrap(),
        ],
    );

    // bare repo
    let bare = root.join("bare.git");
    git(
        root.as_path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );

    let report_path = tmp.path().join("reports/doctor.md");
    let out = run_cli(
        tmp.path(),
        &[
            "doctor",
            "--format",
            "json",
            "--report",
            report_path.to_str().unwrap(),
            root.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let raw = stdout_text(&out);
    assert!(!raw.contains(SECRET_TOKEN));
    let report: Value = serde_json::from_str(&raw).expect("valid doctor JSON");
    assert_eq!(report["command"], "doctor");
    assert_eq!(report["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["read_only"], true);
    assert_eq!(report["auto_cleanup"], false);
    assert!(!report["limitations"].as_array().unwrap().is_empty());

    let repos = report["repos"].as_array().unwrap();
    let clean = repo_by_suffix(repos, "/clean");
    assert_eq!(clean["risk"], "low");

    let dirty = repo_by_suffix(repos, "/dirty");
    assert_eq!(dirty["risk"], "high");
    assert_eq!(dirty["staged"], 1);
    assert_eq!(dirty["unstaged"], 1);
    assert_eq!(dirty["untracked"], 1);
    assert_eq!(dirty["ignored"], 1);
    for reason in [
        "staged_changes",
        "unstaged_changes",
        "untracked_files",
        "ignored_files",
    ] {
        assert!(
            dirty["risk_reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == reason),
            "dirty missing reason {reason}: {dirty}"
        );
    }

    let stashed = repo_by_suffix(repos, "/stashed");
    assert_eq!(stashed["risk"], "high");
    assert_eq!(stashed["stashes"], 1);
    assert!(
        stashed["risk_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "stash_present")
    );

    let unique = repo_by_suffix(repos, "/unique");
    assert_eq!(unique["risk"], "high");
    assert_eq!(unique["unique_commits"], 1);
    assert!(
        unique["risk_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "unique_commits")
    );

    let wtlink_info = repo_by_suffix(repos, "/wtlinked");
    assert_eq!(wtlink_info["risk"], "high");
    assert_eq!(wtlink_info["shared_worktree"], true);
    assert!(wtlink_info["worktree_count"].as_u64().unwrap() >= 2);
    assert!(
        wtlink_info["risk_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "shared_worktree")
    );
    let wtbase_info = repo_by_suffix(repos, "/wtbase");
    assert_eq!(wtbase_info["shared_worktree"], true);

    let subparent = repo_by_suffix(repos, "/subparent");
    assert_eq!(subparent["risk"], "high");
    assert_eq!(subparent["submodules"].as_array().unwrap().len(), 1);
    assert_eq!(subparent["submodules"][0]["status"], "clean");
    assert!(
        subparent["risk_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "submodules_present")
    );
    let subrepo = repo_by_suffix(repos, "/subparent/sub");
    assert_eq!(subrepo["kind"], "submodule");
    assert_eq!(subrepo["is_submodule"], true);

    let broken_info = repo_by_suffix(repos, "/broken");
    assert_eq!(broken_info["risk"], "unknown");
    assert!(
        broken_info["unknown_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "invalid_repo")
    );

    let shallow_info = repo_by_suffix(repos, "/shallow");
    assert_eq!(shallow_info["risk"], "unknown");
    assert_eq!(shallow_info["shallow"], true);
    assert!(
        shallow_info["unknown_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "shallow_clone_history_incomplete")
    );

    let bare_info = repo_by_suffix(repos, "/bare.git");
    assert_eq!(bare_info["kind"], "bare");
    assert_eq!(bare_info["risk"], "medium");

    let md = fs::read_to_string(&report_path).expect("doctor report should exist");
    assert!(md.contains("# git-repo-scanner doctor 报告"));
    assert!(md.contains("auto_cleanup=false"));
    assert!(!md.contains(SECRET_TOKEN));

    // doctor 绝不自动清理：运行后脏文件仍在
    assert!(dirty_dir.join("staged.txt").exists());
    assert!(dirty_dir.join("untracked.txt").exists());
    assert!(dirty_dir.join("ignored.log").exists());

    // 用户人工处理后复扫验证（模拟用户自己清理，不是工具清理）
    git(&dirty_dir, &["reset", "--hard", "-q"]);
    for f in ["staged.txt", "untracked.txt", "ignored.log"] {
        let _ = fs::remove_file(dirty_dir.join(f));
    }
    let rescan = run_cli(
        tmp.path(),
        &["doctor", "--format", "json", dirty_dir.to_str().unwrap()],
    );
    assert!(rescan.status.success());
    let rescan_report: Value = serde_json::from_str(&stdout_text(&rescan)).unwrap();
    let rescan_repo = &rescan_report["repos"][0];
    assert_eq!(rescan_repo["risk"], "low");
    assert_eq!(rescan_repo["staged"], 0);
    assert_eq!(rescan_repo["unstaged"], 0);
    assert_eq!(rescan_repo["untracked"], 0);
    assert_eq!(rescan_repo["ignored"], 0);

    let table = run_cli(tmp.path(), &["doctor", root.to_str().unwrap()]);
    assert!(table.status.success());
    let table_text = stdout_text(&table);
    assert!(table_text.contains("风险"));
    assert!(table_text.contains("绝不自动清理"));
}

#[test]
fn size_dedupes_hardlinks_shared_storage_and_reclaims_safely() {
    let tmp = TempDir::new("size");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let data = vec![b'x'; 10_000];
    let shared_data = vec![b'y'; 65_536];

    // 两个同源且都低风险的干净副本 -> 可释放候选（保留 a/dup，估算 b/dup）
    create_synced_repo(
        &root,
        "a/dup",
        &format!("https://{SECRET_TOKEN}@github.com/acme/dup.git"),
        &[("data.bin", &data)],
    );
    create_synced_repo(
        &root,
        "b/dup",
        "git@github.com:acme/dup.git",
        &[("data.bin", &data)],
    );

    // 不同仓库之间的硬链接：物理只计一次，两个仓库各记共享字节
    let (h1, _) = create_synced_repo(
        &root,
        "h1",
        "https://github.com/acme/h1.git",
        &[("shared.bin", &shared_data)],
    );
    let (h2, _) = create_synced_repo(
        &root,
        "h2",
        "https://github.com/acme/h2.git",
        &[("shared.bin", &shared_data)],
    );
    fs::remove_file(h2.join("shared.bin")).unwrap();
    fs::hard_link(h1.join("shared.bin"), h2.join("shared.bin")).unwrap();
    // 符号链接循环：不应跟随或死循环
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("..", h1.join("loop-link")).unwrap();
    }

    // worktree 共享 common git dir
    let (wtbase, _) = create_synced_repo(&root, "wtbase", "https://github.com/acme/wt.git", &[]);
    let wtlink = root.join("wtlinked");
    git(
        &wtbase,
        &[
            "worktree",
            "add",
            "-q",
            wtlink.to_str().unwrap(),
            "-b",
            "wtlinked",
        ],
    );
    let wt_head = git(&wtlink, &["rev-parse", "HEAD"]);
    set_tracking_branch(&wtlink, "wtlinked", &wt_head);

    // 外部仓库通过符号链接挂入 root：不应被发现/统计
    let external = tmp.path().join("external");
    create_synced_repo(
        tmp.path(),
        "external",
        "https://github.com/acme/external.git",
        &[],
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&external, root.join("link-external")).unwrap();
    }

    let report_path = tmp.path().join("reports/size.md");
    let out = run_cli(
        tmp.path(),
        &[
            "size",
            "--format",
            "json",
            "--report",
            report_path.to_str().unwrap(),
            root.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let raw = stdout_text(&out);
    assert!(!raw.contains(SECRET_TOKEN));
    let report: Value = serde_json::from_str(&raw).expect("valid size JSON");
    assert_eq!(report["command"], "size");
    assert_eq!(report["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["read_only"], true);
    assert_eq!(report["summary"]["complete"], true);
    assert_eq!(report["summary"]["walk_errors"], 0);

    let repos = report["repos"].as_array().unwrap();
    let paths: Vec<String> = repos
        .iter()
        .map(|r| r["path"].as_str().unwrap().replace('\\', "/"))
        .collect();
    assert!(paths.iter().any(|p| p.ends_with("/a/dup")));
    assert!(paths.iter().any(|p| p.ends_with("/b/dup")));
    assert!(paths.iter().any(|p| p.ends_with("/wtlinked")));
    assert!(
        !paths.iter().any(|p| p.ends_with("/external")),
        "symlink target repo should not be counted: {paths:?}"
    );

    let a_dup = repo_by_suffix(repos, "/a/dup");
    let b_dup = repo_by_suffix(repos, "/b/dup");
    assert_eq!(a_dup["doctor_risk"], "low");
    assert_eq!(b_dup["doctor_risk"], "low");
    assert!(b_dup["unique_bytes"].as_u64().unwrap() > 0);
    let candidates = report["reclaimable_candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "candidates: {candidates:?}");
    assert!(
        candidates[0]["path"]
            .as_str()
            .unwrap()
            .replace('\\', "/")
            .ends_with("/b/dup")
    );
    assert_eq!(
        report["summary"]["reclaimable_bytes"],
        candidates[0]["unique_bytes"]
    );
    assert!(report["summary"]["reclaimable_bytes"].as_u64().unwrap() > 0);

    let h1_info = repo_by_suffix(repos, "/h1");
    let h2_info = repo_by_suffix(repos, "/h2");
    assert!(h1_info["shared_bytes"].as_u64().unwrap() >= 65_536);
    assert!(h2_info["shared_bytes"].as_u64().unwrap() >= 65_536);
    assert!(h1_info["hardlinked_files"].as_u64().unwrap() >= 1);
    assert!(h2_info["hardlinked_files"].as_u64().unwrap() >= 1);
    assert!(report["summary"]["deduped_bytes"].as_u64().unwrap() >= 65_536);
    assert!(
        report["summary"]["total_physical_bytes"].as_u64().unwrap()
            < report["summary"]["naive_total_bytes"].as_u64().unwrap()
    );
    assert!(report["summary"]["skipped_symlinks"].as_u64().unwrap() >= 1);

    let wtlink_info = repo_by_suffix(repos, "/wtlinked");
    assert_eq!(wtlink_info["kind"], "worktree");
    assert!(wtlink_info["shared_bytes"].as_u64().unwrap() > 0);
    assert!(
        !wtlink_info["shared_git_with"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        report["summary"]["shared_git_storage_groups"]
            .as_u64()
            .unwrap()
            >= 1
    );
    let shared_groups = report["shared_git_storages"].as_array().unwrap();
    assert!(shared_groups.iter().any(|g| {
        let repos = g["repos"].as_array().unwrap();
        repos.len() >= 2
            && repos.iter().any(|p| {
                p.as_str()
                    .unwrap()
                    .replace('\\', "/")
                    .ends_with("/wtlinked")
            })
    }));

    let md = fs::read_to_string(&report_path).expect("size report should exist");
    assert!(md.contains("# git-repo-scanner size 报告"));
    assert!(md.contains("可释放估算"));
    assert!(md.contains("局限说明"));
    assert!(!md.contains(SECRET_TOKEN));

    let table = run_cli(tmp.path(), &["size", root.to_str().unwrap()]);
    assert!(table.status.success());
    let table_text = stdout_text(&table);
    assert!(table_text.contains("物理总计"));
    assert!(table_text.contains("可释放估算"));
    assert!(!table_text.contains(SECRET_TOKEN));
}

#[test]
fn find_exports_redacted_markdown_report() {
    let tmp = TempDir::new("find-report");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();
    create_synced_repo(
        &root,
        "demo",
        &format!("https://{SECRET_TOKEN}@github.com/acme/demo.git"),
        &[],
    );
    let report_path = tmp.path().join("reports/find.md");
    let needle = format!("https://{SECRET_TOKEN}@github.com/acme/demo.git");
    let out = run_cli(
        tmp.path(),
        &[
            "--find",
            &needle,
            "--format",
            "json",
            "--report",
            report_path.to_str().unwrap(),
            root.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let raw = stdout_text(&out);
    assert!(!raw.contains(SECRET_TOKEN));
    let json: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(json["count"], 1);
    assert_eq!(json["address"], "https://***@github.com/acme/demo.git");
    let md = fs::read_to_string(&report_path).unwrap();
    assert!(md.contains("# git-repo-scanner --find 报告"));
    assert!(md.contains("https://***@github.com/acme/demo.git"));
    assert!(!md.contains(SECRET_TOKEN));
}

#[test]
fn discovery_handles_nested_bare_symlinks_permissions_and_is_read_only() {
    let tmp = TempDir::new("discover");
    let root = tmp.path().join("root");
    fs::create_dir_all(&root).unwrap();

    // outer repo with token remote + nested repo + symlink loop
    let outer = root.join("outer");
    let outer_head = init_repo(&outer);
    git(
        &outer,
        &[
            "remote",
            "add",
            "origin",
            &format!("https://{SECRET_TOKEN}@github.com/acme/outer.git"),
        ],
    );
    git(
        &outer,
        &["update-ref", "refs/remotes/origin/main", &outer_head],
    );
    git(&outer, &["config", "branch.main.remote", "origin"]);
    git(&outer, &["config", "branch.main.merge", "refs/heads/main"]);
    let nested = outer.join("nested");
    init_repo(&nested);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("..", outer.join("loop")).unwrap();
    }

    // bare repo
    let bare = root.join("bare.git");
    git(
        root.as_path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );

    // external repo reached via symlink should not be traversed
    let external = tmp.path().join("external-repo");
    init_repo(&external);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&external, root.join("link-external")).unwrap();
    }

    // permission-denied directory
    let denied = root.join("denied");
    fs::create_dir_all(&denied).unwrap();
    fs::write(denied.join("secret.txt"), "x").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
    }
    let denied_unreadable = fs::read_dir(&denied).is_err();

    let before_outer = git_raw(&outer, &["status", "--porcelain"]);
    let before_nested = git_raw(&nested, &["status", "--porcelain"]);
    let report_path = tmp.path().join("reports/scan.md");

    let scan = run_cli(
        tmp.path(),
        &[
            "scan",
            "--format",
            "json",
            "--report",
            report_path.to_str().unwrap(),
            root.to_str().unwrap(),
        ],
    );
    assert!(scan.status.success(), "stderr: {}", stderr_text(&scan));
    let raw = stdout_text(&scan);
    assert!(!raw.contains(SECRET_TOKEN), "scan leaked token:\n{raw}");
    let groups: Value = serde_json::from_str(&raw).expect("scan JSON");
    let repos: Vec<&Value> = groups
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["repos"].as_array().unwrap())
        .collect();
    let paths: Vec<String> = repos
        .iter()
        .map(|r| r["path"].as_str().unwrap().replace('\\', "/"))
        .collect();
    assert!(paths.iter().any(|p| p.ends_with("/outer")));
    assert!(paths.iter().any(|p| p.ends_with("/outer/nested")));
    assert!(paths.iter().any(|p| p.ends_with("/bare.git")));
    assert!(
        !paths.iter().any(|p| p.contains("external-repo")),
        "symlink target was traversed: {paths:?}"
    );
    let repo_values: Vec<Value> = repos.iter().map(|r| (*r).clone()).collect();
    assert_eq!(repo_by_suffix(&repo_values, "/bare.git")["kind"], "bare");
    let outer_info = repo_by_suffix(&repo_values, "/outer");
    assert_eq!(outer_info["kind"], "normal");
    assert_eq!(
        outer_info["remote"],
        "https://***@github.com/acme/outer.git"
    );

    // compare 也报告 skipped_dirs（权限错误不中断）且带脱敏
    let compare = run_cli(
        tmp.path(),
        &["compare", "--format", "json", root.to_str().unwrap()],
    );
    assert!(
        compare.status.success(),
        "stderr: {}",
        stderr_text(&compare)
    );
    let compare_raw = stdout_text(&compare);
    assert!(!compare_raw.contains(SECRET_TOKEN));
    let compare_json: Value = serde_json::from_str(&compare_raw).unwrap();
    if denied_unreadable {
        assert!(compare_json["skipped_dirs"].as_u64().unwrap() >= 1);
    }
    let compare_paths: Vec<String> = compare_json["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap().replace('\\', "/"))
        .collect();
    assert!(compare_paths.iter().any(|p| p.ends_with("/outer/nested")));
    assert!(!compare_paths.iter().any(|p| p.contains("external-repo")));
    // 裸仓在 compare 中为已知无效/未知但不应崩
    assert_eq!(
        repo_by_suffix(compare_json["repos"].as_array().unwrap(), "/bare.git")["kind"],
        "bare"
    );

    // doctor / size 同样能处理（含权限错误不崩）
    let doctor = run_cli(
        tmp.path(),
        &["doctor", "--format", "json", root.to_str().unwrap()],
    );
    assert!(doctor.status.success(), "stderr: {}", stderr_text(&doctor));
    assert!(!stdout_text(&doctor).contains(SECRET_TOKEN));
    let size = run_cli(
        tmp.path(),
        &["size", "--format", "json", root.to_str().unwrap()],
    );
    assert!(size.status.success(), "stderr: {}", stderr_text(&size));
    let size_raw = stdout_text(&size);
    assert!(!size_raw.contains(SECRET_TOKEN));
    let size_json: Value = serde_json::from_str(&size_raw).unwrap();
    assert_eq!(size_json["summary"]["complete"], false);

    // 只读：扫描/体检/统计前后仓库状态与工作区未变
    assert_eq!(git_raw(&outer, &["status", "--porcelain"]), before_outer);
    assert_eq!(git_raw(&nested, &["status", "--porcelain"]), before_nested);
    assert!(outer.join("loop").symlink_metadata().is_ok());

    let md = fs::read_to_string(&report_path).expect("scan report should exist");
    assert!(md.contains("# git-repo-scanner scan 报告"));
    assert!(md.contains("脱敏"));
    assert!(!md.contains(SECRET_TOKEN));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&denied, fs::Permissions::from_mode(0o755));
    }
}
