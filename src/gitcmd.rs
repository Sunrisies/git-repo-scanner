// 统一的只读 git 子进程调用（设置 GIT_OPTIONAL_LOCKS=0，避免刷新 index 写入仓库）。

use std::path::Path;
use std::process::{Command, Output};

pub(crate) fn output(dir: &Path, args: &[&str]) -> Option<Output> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()
}

pub(crate) fn success(dir: &Path, args: &[&str]) -> bool {
    output(dir, args)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub(crate) fn stdout(dir: &Path, args: &[&str]) -> Option<String> {
    let out = output(dir, args)?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

pub(crate) fn lines(dir: &Path, args: &[&str]) -> Option<Vec<String>> {
    let text = stdout(dir, args)?;
    if text.is_empty() {
        Some(Vec::new())
    } else {
        Some(text.lines().map(str::to_string).collect())
    }
}
