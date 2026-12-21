// 输出过滤条件：`--filter` 支持 `key=value` 与裸关键词（按名称子串匹配）。
// 多个条件之间是 AND 关系；无法判断的属性（如本地仓库的可见性）视为不匹配。

use crate::github::GitHubRepo;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Clause {
    NameContains(String),
    Lang(String),
    TopLang(String),
    Visibility(bool),
    Fork(bool),
    Archived(bool),
    Empty(bool),
    Dirty(bool),
    State(String),
    Sync(String),
    Missing(bool),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Filter {
    clauses: Vec<Clause>,
    raw: Vec<String>,
}

/// 过滤上下文：由各命令按已有信息填充；缺失维度用 None 表示无法判断。
#[derive(Debug, Default)]
pub(crate) struct FilterContext<'a> {
    pub(crate) name: String,
    pub(crate) languages: Vec<&'a str>,
    pub(crate) top_language: Option<&'a str>,
    pub(crate) is_private: Option<bool>,
    pub(crate) is_fork: Option<bool>,
    pub(crate) is_archived: Option<bool>,
    pub(crate) is_empty: Option<bool>,
    pub(crate) dirty: Option<bool>,
    pub(crate) state: Option<&'a str>,
    pub(crate) sync: Option<&'a str>,
    pub(crate) missing: Option<bool>,
}

impl Filter {
    pub(crate) fn parse(values: &[String]) -> Result<Self, String> {
        let mut clauses = Vec::new();
        let mut raw = Vec::new();
        for value in values {
            raw.push(value.clone());
            for part in value.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                clauses.push(parse_clause(part)?);
            }
        }
        Ok(Self { clauses, raw })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.clauses.is_empty()
    }

    pub(crate) fn raw(&self) -> &[String] {
        &self.raw
    }

    pub(crate) fn matches(&self, ctx: &FilterContext<'_>) -> bool {
        self.clauses.iter().all(|c| match_clause(c, ctx))
    }
}

fn parse_bool(key: &str, value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "y" => Ok(true),
        "false" | "0" | "no" | "n" => Ok(false),
        _ => Err(format!(
            "--filter {key} 需要布尔值（true/false），收到：{value}"
        )),
    }
}

fn parse_clause(part: &str) -> Result<Clause, String> {
    let Some((raw_key, raw_value)) = part.split_once('=') else {
        return Ok(Clause::NameContains(part.to_ascii_lowercase()));
    };
    let key = raw_key.trim().to_ascii_lowercase();
    let value = raw_value.trim();
    if value.is_empty() {
        return Err(format!("--filter 条件缺少值：{part}"));
    }
    match key.as_str() {
        "name" | "q" | "repo" => Ok(Clause::NameContains(value.to_ascii_lowercase())),
        "lang" | "language" => Ok(Clause::Lang(value.to_ascii_lowercase())),
        "top" | "top_language" => Ok(Clause::TopLang(value.to_ascii_lowercase())),
        "visibility" | "vis" => match value.to_ascii_lowercase().as_str() {
            "private" => Ok(Clause::Visibility(true)),
            "public" => Ok(Clause::Visibility(false)),
            _ => Err(format!(
                "--filter visibility 需要 public 或 private，收到：{value}"
            )),
        },
        "fork" | "is_fork" => Ok(Clause::Fork(parse_bool(&key, value)?)),
        "archived" | "is_archived" => Ok(Clause::Archived(parse_bool(&key, value)?)),
        "empty" | "is_empty" => Ok(Clause::Empty(parse_bool(&key, value)?)),
        "dirty" => Ok(Clause::Dirty(parse_bool(&key, value)?)),
        "state" => {
            let v = value.to_ascii_lowercase();
            match v.as_str() {
                "ok" | "empty" | "invalid" | "unknown" | "missing" | "cloned" => {
                    Ok(Clause::State(v))
                }
                _ => Err(format!(
                    "--filter state 支持 ok/empty/invalid/unknown/missing/cloned，收到：{value}"
                )),
            }
        }
        "sync" => {
            let v = value.to_ascii_lowercase();
            match v.as_str() {
                "synced" | "ahead" | "behind" | "diverged" | "unknown" => Ok(Clause::Sync(v)),
                _ => Err(format!(
                    "--filter sync 支持 synced/ahead/behind/diverged/unknown，收到：{value}"
                )),
            }
        }
        "missing" | "is_missing" => Ok(Clause::Missing(parse_bool(&key, value)?)),
        _ => Err(format!(
            "不支持的 --filter 条件：{raw_key}（支持 name/lang/top/visibility/fork/archived/empty/dirty/state/sync/missing，试试 --help）"
        )),
    }
}

fn match_clause(clause: &Clause, ctx: &FilterContext<'_>) -> bool {
    let name_lower = ctx.name.to_ascii_lowercase();
    match clause {
        Clause::NameContains(needle) => name_lower.contains(needle),
        Clause::Lang(lang) => ctx.languages.iter().any(|l| l.eq_ignore_ascii_case(lang)),
        Clause::TopLang(lang) => ctx
            .top_language
            .map(|t| t.eq_ignore_ascii_case(lang))
            .unwrap_or(false),
        Clause::Visibility(private) => ctx.is_private.map(|v| v == *private).unwrap_or(false),
        Clause::Fork(v) => ctx.is_fork.map(|x| x == *v).unwrap_or(false),
        Clause::Archived(v) => ctx.is_archived.map(|x| x == *v).unwrap_or(false),
        Clause::Empty(v) => ctx.is_empty.map(|x| x == *v).unwrap_or(false),
        Clause::Dirty(v) => ctx.dirty.map(|x| x == *v).unwrap_or(false),
        Clause::State(v) => ctx
            .state
            .map(|s| s.eq_ignore_ascii_case(v))
            .unwrap_or(false),
        Clause::Sync(v) => ctx.sync.map(|s| s.eq_ignore_ascii_case(v)).unwrap_or(false),
        Clause::Missing(v) => ctx.missing.map(|x| x == *v).unwrap_or(false),
    }
}

/// 以远端 GitHub 仓库信息构造上下文（用于 github/missing 命令）。
pub(crate) fn context_for_remote<'a>(
    repo: &'a GitHubRepo,
    missing: Option<bool>,
) -> FilterContext<'a> {
    FilterContext {
        name: repo.name_with_owner.clone(),
        languages: repo.languages.iter().map(|l| l.name.as_str()).collect(),
        top_language: repo.top_language.as_deref(),
        is_private: Some(repo.is_private),
        is_fork: Some(repo.is_fork),
        is_archived: Some(repo.is_archived),
        is_empty: Some(repo.is_empty),
        dirty: None,
        state: None,
        sync: None,
        missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(languages: Vec<&'a str>) -> FilterContext<'a> {
        FilterContext {
            name: "Sunrisies/Demo-Repo".to_string(),
            languages,
            top_language: Some("Rust"),
            is_private: Some(true),
            is_fork: Some(false),
            is_archived: Some(false),
            is_empty: Some(false),
            dirty: Some(true),
            state: Some("ok"),
            sync: Some("unknown"),
            missing: Some(false),
        }
    }

    #[test]
    fn parses_and_matches_combined_clauses() {
        let f =
            Filter::parse(&["name=demo,lang=rust".into(), "visibility=private".into()]).unwrap();
        assert!(f.matches(&ctx(vec!["Rust", "Shell"])));
        let f2 = Filter::parse(&["visibility=public".into()]).unwrap();
        assert!(!f2.matches(&ctx(vec!["Rust"])));
        let f3 = Filter::parse(&["top=rust,state=ok,sync=unknown,dirty=true".into()]).unwrap();
        assert!(f3.matches(&ctx(vec!["Rust"])));
        let bare = Filter::parse(&["demo-repo".into()]).unwrap();
        assert!(bare.matches(&ctx(vec![])));
    }

    #[test]
    fn rejects_unknown_keys_and_bad_values() {
        assert!(Filter::parse(&["foo=bar".into()]).is_err());
        assert!(Filter::parse(&["fork=maybe".into()]).is_err());
        assert!(Filter::parse(&["visibility=internal".into()]).is_err());
        assert!(Filter::parse(&["sync=weird".into()]).is_err());
        assert!(Filter::parse(&["lang=".into()]).is_err());
    }
}
