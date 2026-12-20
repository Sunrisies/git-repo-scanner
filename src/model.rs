use serde::Serialize;
use std::path::PathBuf;

/// 仓库形态：普通仓库、裸仓、链接 worktree、子模块。
#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RepoKind {
    Normal,
    Bare,
    Worktree,
    Submodule,
}

/// 相对线上(origin/同名分支)的状态
#[derive(Debug, Serialize, Clone, PartialEq)]
pub(crate) enum BranchStatus {
    /// 与线上一致
    Synced,
    /// 有差异：ahead 领先线上, behind 落后线上
    Diverged { ahead: u32, behind: u32 },
    /// 本地没有对应的线上分支(线上还没这个分支)
    NoUpstream,
    /// detached HEAD / 读不到分支
    Detached,
    /// 没有任何 remote，没法比
    NoRemote,
    /// .git 存在但读不到/解析失败（损坏或权限问题），不是正常的 detached
    Invalid,
}

impl BranchStatus {
    pub(crate) fn ahead(&self) -> Option<u32> {
        match self {
            BranchStatus::Diverged { ahead, .. } => Some(*ahead),
            BranchStatus::Synced => Some(0),
            _ => None,
        }
    }

    pub(crate) fn behind(&self) -> Option<u32> {
        match self {
            BranchStatus::Diverged { behind, .. } => Some(*behind),
            BranchStatus::Synced => Some(0),
            _ => None,
        }
    }

    /// 距离线上的"总差距"，用于排序；越小越接近线上
    pub(crate) fn distance(&self) -> u32 {
        match self {
            BranchStatus::Diverged { ahead, behind } => ahead + behind,
            BranchStatus::Synced => 0,
            _ => u32::MAX,
        }
    }

    pub(crate) fn label(&self) -> String {
        match self {
            BranchStatus::Synced => "✓ 同步".into(),
            BranchStatus::Diverged { ahead: 0, behind } => format!("↓{behind}"),
            BranchStatus::Diverged { ahead, behind: 0 } => format!("↑{ahead}"),
            BranchStatus::Diverged { ahead, behind } => format!("↑{ahead} ↓{behind}"),
            BranchStatus::NoUpstream => "⊘ 线上无此分支".into(),
            BranchStatus::Detached => "◦ detached".into(),
            BranchStatus::NoRemote => "◦ 无 remote".into(),
            BranchStatus::Invalid => "✗ 读取失败".into(),
        }
    }

    /// 终端 ANSI 前景色码（颜色 + 符号 + 文字三重编码，不单靠颜色也能辨认）
    pub(crate) fn color_code(&self) -> &'static str {
        match self {
            BranchStatus::Synced => "\x1b[32m",                    // 绿：一致
            BranchStatus::Diverged { ahead: 0, .. } => "\x1b[31m", // 红：落后，该 pull
            BranchStatus::Diverged { behind: 0, .. } => "\x1b[33m", // 黄：领先，未 push
            BranchStatus::Diverged { .. } => "\x1b[35m",           // 品红：分叉
            BranchStatus::NoUpstream => "\x1b[90m",                // 亮黑/灰：线上无
            BranchStatus::Detached | BranchStatus::NoRemote => "\x1b[2m", // 暗淡：无法比较
            BranchStatus::Invalid => "\x1b[31m",                   // 红：仓库异常，需要关注
        }
    }
}

#[derive(Debug, Serialize, Clone)]
pub(crate) struct RepoInfo {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) kind: RepoKind,
    pub(crate) branch: Option<String>, // None = detached HEAD / 读不到
    pub(crate) head: Option<String>,   // HEAD commit（完整 SHA），读不到为 None
    pub(crate) tags: Vec<String>,      // 指向 HEAD 的标签名
    pub(crate) status: BranchStatus,
    pub(crate) dirty: Option<bool>, // Some(true)=有改动, Some(false)=干净, None=未检查/无法检查
    pub(crate) remote: Option<String>, // 已脱敏；None = 没有 remote
}

#[derive(Debug, Serialize)]
pub(crate) struct RepoGroup {
    pub(crate) group_by: &'static str,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) remote_url: Option<String>, // 同源分组的展示地址（已脱敏）；同名分组为 None
    pub(crate) repos: Vec<RepoInfo>,
}

#[derive(Debug, Serialize)]
pub(crate) struct FindResult {
    pub(crate) address: String,
    pub(crate) roots: Vec<String>,
    pub(crate) count: usize,
    pub(crate) skipped_dirs: usize,
    pub(crate) repos: Vec<RepoInfo>,
}

/// 分支列的显示：异常仓库不显示 <detached>（容易误导），改显示 <异常>
pub(crate) fn branch_label(branch: &Option<String>, status: &BranchStatus) -> String {
    if *status == BranchStatus::Invalid {
        return "<异常>".into();
    }
    branch.clone().unwrap_or_else(|| "<detached>".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_labels_for_invalid_and_detached() {
        assert_eq!(branch_label(&None, &BranchStatus::Invalid), "<异常>");
        assert_eq!(branch_label(&None, &BranchStatus::Detached), "<detached>");
        assert_eq!(
            branch_label(&Some("main".into()), &BranchStatus::Synced),
            "main"
        );
    }
}
