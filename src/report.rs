// 分组（同源/同名）与表格渲染。

use crate::cli::GroupBy;
use crate::model::{RepoGroup, RepoInfo, branch_label};
use crate::remote::{normalize_addr, repo_name_from_remote};
use std::collections::HashMap;

/// 按同源（归一化 remote）分组；没有 remote 的归到最后一组。
pub(crate) fn group_by_remote(repos: &[RepoInfo]) -> Vec<RepoGroup> {
    let mut map: HashMap<String, (String, Vec<RepoInfo>)> = HashMap::new();
    let mut no_remote: Vec<RepoInfo> = Vec::new();

    for info in repos {
        match &info.remote {
            Some(url) => {
                let key = normalize_addr(url);
                let entry = map.entry(key).or_insert_with(|| (url.clone(), Vec::new()));
                // 同源不同协议/大小写时，选字典序最小的脱敏地址作为展示，保证稳定
                if url < &entry.0 {
                    entry.0 = url.clone();
                }
                entry.1.push(info.clone());
            }
            None => no_remote.push(info.clone()),
        }
    }

    let mut groups: Vec<RepoGroup> = map
        .into_iter()
        .map(|(key, (display_url, mut repos))| {
            sort_repos(&mut repos);
            let name = repo_name_from_remote(&display_url).unwrap_or_else(|| display_url.clone());
            RepoGroup {
                group_by: GroupBy::Remote.as_str(),
                key,
                name,
                remote_url: Some(display_url),
                repos,
            }
        })
        .collect();

    // 多目录对应同一仓库地址的组排前面（本地副本多的在前），数量相同再按 key 排
    groups.sort_by(|a, b| {
        b.repos
            .len()
            .cmp(&a.repos.len())
            .then_with(|| a.key.cmp(&b.key))
    });

    if !no_remote.is_empty() {
        sort_repos(&mut no_remote);
        groups.push(RepoGroup {
            group_by: GroupBy::Remote.as_str(),
            key: "no-remote".into(),
            name: "无 remote".into(),
            remote_url: None,
            repos: no_remote,
        });
    }

    groups
}

/// 按仓库同名（忽略大小写）分组；同名仓库可来自不同远端。
pub(crate) fn group_by_name(repos: &[RepoInfo]) -> Vec<RepoGroup> {
    let mut map: HashMap<String, Vec<RepoInfo>> = HashMap::new();
    for info in repos {
        let key = info.name.to_ascii_lowercase();
        map.entry(key).or_default().push(info.clone());
    }

    let mut groups: Vec<RepoGroup> = map
        .into_iter()
        .map(|(key, mut repos)| {
            sort_repos(&mut repos);
            let name = repos
                .first()
                .map(|r| r.name.clone())
                .unwrap_or_else(|| key.clone());
            RepoGroup {
                group_by: GroupBy::Name.as_str(),
                key,
                name,
                remote_url: None,
                repos,
            }
        })
        .collect();

    groups.sort_by(|a, b| {
        b.repos
            .len()
            .cmp(&a.repos.len())
            .then_with(|| a.key.cmp(&b.key))
    });
    groups
}

/// 同 remote 内排序：先按 branch，同分支的按「离线上最近」优先。
/// 判定用 behind（落后线上几个提交）为主、ahead 为辅，都一样再按路径。
fn sort_repos(repos: &mut [RepoInfo]) {
    repos.sort_by(|a, b| {
        a.branch
            .cmp(&b.branch)
            .then_with(|| {
                let ka = (a.status.behind(), a.status.ahead());
                let kb = (b.status.behind(), b.status.ahead());
                // None(无线上) 排到有值的后面
                match (ka.1.is_some(), kb.1.is_some()) {
                    (true, true) => a.status.distance().cmp(&b.status.distance()),
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    (false, false) => std::cmp::Ordering::Equal,
                }
            })
            .then_with(|| a.path.cmp(&b.path))
    });
}

// ---------- 表格输出 ----------

fn display_width(s: &str) -> usize {
    s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

fn pad(s: &str, w: usize) -> String {
    let d = display_width(s);
    if d >= w {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(w - d))
    }
}

pub(crate) fn short_head(head: &Option<String>) -> String {
    match head {
        Some(h) => {
            let chars: Vec<char> = h.chars().collect();
            if chars.len() > 7 {
                chars[..7].iter().collect()
            } else {
                h.clone()
            }
        }
        None => "—".into(),
    }
}

pub(crate) fn tags_label(tags: &[String]) -> String {
    if tags.is_empty() {
        "—".into()
    } else {
        tags.join(",")
    }
}

pub(crate) fn print_table(groups: &[RepoGroup], group_by: GroupBy) {
    const RESET: &str = "\x1b[0m";
    const DIM: &str = "\x1b[2m";
    const TREE_MID: &str = "├─";
    const TREE_LAST: &str = "└─";
    const CONT: &str = "│"; // 中间项下探的竖线，让子行与父项对齐
    const INDENT: &str = "  "; // 子行相对路径的缩进

    // 先算列宽（用纯文本，不含 ANSI 码）
    let mut branch_w = display_width("Branch");
    let mut diff_w = display_width("Diff");
    let mut head_w = display_width("HEAD");
    let mut tags_w = display_width("Tags");
    let mut dirty_w = display_width("本地改动");
    for g in groups {
        for r in &g.repos {
            let b = branch_label(&r.branch, &r.status);
            branch_w = branch_w.max(display_width(&b));
            diff_w = diff_w.max(display_width(&r.status.label()));
            head_w = head_w.max(display_width(&short_head(&r.head)));
            tags_w = tags_w.max(display_width(&tags_label(&r.tags)));
            dirty_w = dirty_w.max(display_width(&dirty_label(r.dirty)));
        }
    }

    // 表头（路径行前缀 `├─ ` 占 3 个显示宽度）
    println!(
        "{DIM}   {}  {}  {}  {}  {}{RESET}",
        pad("Branch", branch_w),
        pad("Diff", diff_w),
        pad("HEAD", head_w),
        pad("Tags", tags_w),
        pad("本地改动", dirty_w),
    );

    for (idx, g) in groups.iter().enumerate() {
        if idx > 0 {
            println!(); // 仓库之间空一行
        }
        // 组头
        let title = match group_by {
            GroupBy::Remote => g.remote_url.clone().unwrap_or_else(|| "<无 remote>".into()),
            GroupBy::Name => format!("同名：{}", g.name),
        };
        println!("{DIM}{title}{RESET}");

        let n = g.repos.len();
        for (i, r) in g.repos.iter().enumerate() {
            let is_last = i + 1 == n;
            let twig = if is_last { TREE_LAST } else { TREE_MID };
            let stem = if is_last { " " } else { CONT }; // 子行延续竖线
            let branch = branch_label(&r.branch, &r.status);

            // 路径行：同名分组时附带展示该仓库的 remote（已脱敏）
            if group_by == GroupBy::Name {
                let remote = r.remote.as_deref().unwrap_or("<无 remote>");
                println!("{twig} {}  {DIM}{remote}{RESET}", r.path.display());
            } else {
                println!("{twig} {}", r.path.display());
            }

            // Branch / Diff / HEAD / Tags / 本地改动 子行，缩进到路径下
            let diff = format!(
                "{}{}{}",
                r.status.color_code(),
                pad(&r.status.label(), diff_w),
                RESET
            );
            let dirty = dirty_label(r.dirty);
            let dirty_colored = match r.dirty {
                Some(true) => format!("\x1b[31m{}{RESET}", pad(&dirty, dirty_w)),
                Some(false) => format!("\x1b[32m{}{RESET}", pad(&dirty, dirty_w)),
                None => format!("{DIM}{}{RESET}", pad(&dirty, dirty_w)),
            };
            println!(
                "{DIM}{stem}{RESET}{INDENT}{}  {diff}  {}  {}  {dirty_colored}",
                pad(&branch, branch_w),
                pad(&short_head(&r.head), head_w),
                pad(&tags_label(&r.tags), tags_w),
            );
        }
    }

    println!(
        "\n注：Diff 为相对线上 origin/同名分支（或配置的上游分支）的差距（↑ 领先 / ↓ 落后），基于本地上次 fetch 的缓存，不自动 fetch。"
    );
    println!(
        "本地改动：加 --dirty 时检查工作区未提交改动（含未跟踪文件）；红=有改动  绿=干净  灰=未检查/无法检查。"
    );
    println!("颜色：绿=同步  黄=领先未push  红=落后需pull  品红=分叉  灰=线上无此分支/无法比较。");
    println!("分组：默认同源（归一化 remote）为一组；--group-by name 按仓库同名分组。");
    println!("凭据：remote 地址中的用户名/密码/token 等已脱敏为 ***。");
}

/// dirty 的显示文案：None=未检查（未加 --dirty 或无法检查）
pub(crate) fn dirty_label(dirty: Option<bool>) -> String {
    match dirty {
        Some(true) => "有改动".into(),
        Some(false) => "干净".into(),
        None => "—".into(),
    }
}

/// 生成扫描结果的脱敏 Markdown 报告。
pub(crate) fn markdown_report(groups: &[RepoGroup], group_by: GroupBy) -> String {
    let mut out = String::new();
    out.push_str("# git-repo-scanner scan 报告\n\n");
    out.push_str(&format!(
        "- 版本：`{}`\n- 分组方式：{}\n- 分组数：{}\n- 仓库数：{}\n\n",
        env!("CARGO_PKG_VERSION"),
        group_by.as_str(),
        groups.len(),
        groups.iter().map(|g| g.repos.len()).sum::<usize>()
    ));
    out.push_str("| 分组 | 仓库 | 形态 | 分支 | 状态 | HEAD | Tags | 本地改动 | 远端（脱敏） |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for g in groups {
        let title = match group_by {
            GroupBy::Remote => g.remote_url.clone().unwrap_or_else(|| "<无 remote>".into()),
            GroupBy::Name => format!("同名：{}", g.name),
        };
        for r in &g.repos {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                md_cell(&title),
                md_cell(&r.path.display().to_string()),
                match r.kind {
                    crate::model::RepoKind::Normal => "normal",
                    crate::model::RepoKind::Bare => "bare",
                    crate::model::RepoKind::Worktree => "worktree",
                    crate::model::RepoKind::Submodule => "submodule",
                },
                md_cell(&branch_label(&r.branch, &r.status)),
                md_cell(&r.status.label()),
                md_cell(&short_head(&r.head)),
                md_cell(&tags_label(&r.tags)),
                md_cell(&dirty_label(r.dirty)),
                md_cell(r.remote.as_deref().unwrap_or("<无 remote>"))
            ));
        }
    }
    out.push_str("\n> 所有 remote 地址中的凭据均已脱敏为 `***`；Diff 基于本地上次 fetch 的缓存，不自动 fetch。\n");
    out
}

fn md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BranchStatus;
    use crate::remote::sanitize_remote_url;
    use std::path::PathBuf;

    fn repo(path: &str, name: &str, remote: Option<&str>, branch: Option<&str>) -> RepoInfo {
        RepoInfo {
            path: PathBuf::from(path),
            name: name.to_string(),
            kind: crate::model::RepoKind::Normal,
            branch: branch.map(str::to_string),
            head: Some("0123456789abcdef0123456789abcdef01234567".into()),
            tags: vec![],
            status: BranchStatus::Synced,
            dirty: None,
            remote: remote.map(sanitize_remote_url),
        }
    }

    #[test]
    fn group_by_remote_merges_same_source() {
        let repos = vec![
            repo(
                "a/demo",
                "demo",
                Some("https://token@github.com/acme/demo.git"),
                Some("main"),
            ),
            repo(
                "b/demo",
                "demo",
                Some("git@github.com:acme/demo.git"),
                Some("main"),
            ),
            repo(
                "c/other",
                "other",
                Some("https://github.com/acme/other.git"),
                Some("main"),
            ),
            repo("d/local", "local", None, Some("main")),
        ];
        let groups = group_by_remote(&repos);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].key, "github.com/acme/demo");
        assert_eq!(groups[0].repos.len(), 2);
        assert_eq!(groups[0].repos[0].path, PathBuf::from("a/demo"));
        assert_eq!(
            groups[0].repos[0].remote.as_deref(),
            Some("https://***@github.com/acme/demo.git")
        );
        assert_eq!(
            groups[0].remote_url.as_deref(),
            Some("git@github.com:acme/demo.git")
        );
        assert_eq!(groups.last().unwrap().remote_url, None);
    }

    #[test]
    fn group_by_name_merges_different_remotes() {
        let repos = vec![
            repo(
                "a/demo",
                "demo",
                Some("https://github.com/acme/demo.git"),
                Some("main"),
            ),
            repo(
                "b/demo",
                "demo",
                Some("https://github.com/other/demo.git"),
                Some("main"),
            ),
            repo(
                "c/other",
                "other",
                Some("https://github.com/acme/other.git"),
                Some("main"),
            ),
        ];
        let groups = group_by_name(&repos);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].key, "demo");
        assert_eq!(groups[0].repos.len(), 2);
        assert_eq!(groups[0].remote_url, None);
        assert_eq!(groups[0].group_by, "name");
    }

    #[test]
    fn labels_for_tags_and_dirty() {
        assert_eq!(tags_label(&[]), "—");
        assert_eq!(tags_label(&["v1".into(), "v2".into()]), "v1,v2");
        assert_eq!(dirty_label(None), "—");
        assert_eq!(dirty_label(Some(true)), "有改动");
        assert_eq!(dirty_label(Some(false)), "干净");
    }
}
