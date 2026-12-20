/// 隐藏远端地址中的凭据：URL 中的 userinfo（user:pass 或 token）替换成 `***`，
/// 查询参数中敏感字段（token/key/password 等）的值也替换成 `***`。
pub(crate) fn sanitize_remote_url(raw: &str) -> String {
    let s = raw.trim();
    if let Some(scheme_idx) = s.find("://") {
        let scheme_end = scheme_idx + 3;
        let rest = &s[scheme_end..];
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let tail = &rest[authority_end..];
        let mut out = String::new();
        out.push_str(&s[..scheme_end]);
        if let Some(at) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        out.push_str(&mask_query_secrets(tail));
        out
    } else {
        // scp-like 地址（user@host:path）：标准 git 用户名不是凭据，保留；
        // 若出现 user:pass@host:path 这类带密码形式则脱敏。
        if let Some(at) = s.find('@') {
            let before = &s[..at];
            if before.contains(':') && !is_drive_prefix(before) {
                return format!("***@{}", &s[at + 1..]);
            }
        }
        s.to_string()
    }
}

fn is_drive_prefix(s: &str) -> bool {
    s.len() == 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic()
}

fn mask_query_secrets(tail: &str) -> String {
    let Some(q) = tail.find('?') else {
        return tail.to_string();
    };
    let (path, query_and_frag) = tail.split_at(q);
    let query_and_frag = &query_and_frag[1..];
    let (query, frag) = match query_and_frag.split_once('#') {
        Some((q, f)) => (q, Some(f)),
        None => (query_and_frag, None),
    };
    if query.is_empty() {
        return tail.to_string();
    }
    let masked: Vec<String> = query
        .split('&')
        .map(|pair| {
            if let Some((k, _)) = pair.split_once('=') {
                if is_sensitive_query_key(k) {
                    format!("{k}=***")
                } else {
                    pair.to_string()
                }
            } else if is_sensitive_query_key(pair) {
                format!("{pair}=***")
            } else {
                pair.to_string()
            }
        })
        .collect();
    let mut out = format!("{path}?{}", masked.join("&"));
    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    out
}

fn is_sensitive_query_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    [
        "token",
        "auth",
        "password",
        "passwd",
        "pwd",
        "secret",
        "sig",
        "signature",
        "key",
    ]
    .iter()
    .any(|needle| k.contains(needle))
}

/// 归一化 git 地址用于分组/查找：去协议、去凭据/用户信息、统一 ssh scp 形式、
/// 忽略大小写与尾部 .git，得到 `host/owner/repo` 形式的同源标识。
pub(crate) fn normalize_addr(raw: &str) -> String {
    let sanitized = sanitize_remote_url(raw);
    let s = sanitized.trim();
    let has_scheme = s.contains("://");
    let without_scheme = match s.find("://") {
        Some(idx) => &s[idx + 3..],
        None => s,
    };
    // 去掉 authority 中的 userinfo（位于第一个 '/' 和 ':' 之前）
    let after_user = match without_scheme.find('@') {
        Some(at) => {
            let first_slash = without_scheme.find('/').unwrap_or(without_scheme.len());
            let first_colon = without_scheme.find(':').unwrap_or(usize::MAX);
            if at < first_slash && at < first_colon {
                &without_scheme[at + 1..]
            } else {
                without_scheme
            }
        }
        None => without_scheme,
    };
    let mut norm = if !has_scheme && !is_scp_like_local(after_user) {
        // scp-like: host:owner/repo → host/owner/repo
        let maybe_colon = after_user.find(':');
        if let Some(colon) = maybe_colon {
            if !is_drive_prefix(&after_user[..=colon]) {
                let before = &after_user[..colon];
                let after = &after_user[colon + 1..];
                if !before.contains('/') && !before.is_empty() && !after.starts_with("//") {
                    format!("{before}/{after}")
                } else {
                    after_user.to_string()
                }
            } else {
                after_user.to_string()
            }
        } else {
            after_user.to_string()
        }
    } else {
        after_user.to_string()
    };
    norm = norm.to_ascii_lowercase();
    while norm.ends_with('/') {
        norm.pop();
    }
    if let Some(stripped) = norm.strip_suffix(".git") {
        norm = stripped.to_string();
    }
    while norm.ends_with('/') {
        norm.pop();
    }
    norm
}

fn is_scp_like_local(s: &str) -> bool {
    // 本地绝对/相对路径（以 / 或 ./ 或 Windows 盘符开头）不是 scp 地址
    s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || (s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic())
}

/// 从远端地址提取仓库名（路径最后一段，去掉 .git）。
pub(crate) fn repo_name_from_remote(raw: &str) -> Option<String> {
    let sanitized = sanitize_remote_url(raw);
    let s = sanitized.trim();
    let s = s.split(['?', '#']).next().unwrap_or(s);
    let path = if let Some(idx) = s.find("://") {
        let rest = &s[idx + 3..];
        let auth_end = rest.find('/').unwrap_or(rest.len());
        if auth_end == rest.len() {
            return None;
        }
        &rest[auth_end + 1..]
    } else if let Some(at) = s.find('@') {
        let after = &s[at + 1..];
        let colon = after.find(':')?;
        &after[colon + 1..]
    } else if let Some(colon) = s.find(':') {
        if is_drive_prefix(&s[..=colon]) {
            s
        } else {
            &s[colon + 1..]
        }
    } else {
        s
    };
    let path = path.trim_end_matches(['/', '\\']);
    let name = path.rsplit(['/', '\\']).next()?.trim();
    let name = name.strip_suffix(".git").unwrap_or(name);
    if name.is_empty() || name == "." || name == ".." {
        None
    } else {
        Some(name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_hides_userinfo_and_tokens() {
        assert_eq!(
            sanitize_remote_url("https://ghp_secret123@github.com/acme/demo.git"),
            "https://***@github.com/acme/demo.git"
        );
        assert_eq!(
            sanitize_remote_url("https://user:pass@github.com/acme/demo.git"),
            "https://***@github.com/acme/demo.git"
        );
        assert_eq!(
            sanitize_remote_url("ssh://git@github.com/acme/demo.git"),
            "ssh://***@github.com/acme/demo.git"
        );
        assert_eq!(
            sanitize_remote_url("git@github.com:acme/demo.git"),
            "git@github.com:acme/demo.git"
        );
        assert_eq!(
            sanitize_remote_url("https://github.com/acme/demo.git"),
            "https://github.com/acme/demo.git"
        );
    }

    #[test]
    fn sanitize_masks_sensitive_query_params() {
        let masked =
            sanitize_remote_url("https://host/repo.git?token=abc123&ref=main&access_token=xyz");
        assert_eq!(
            masked,
            "https://host/repo.git?token=***&ref=main&access_token=***"
        );
        assert!(!masked.contains("abc123"));
        assert!(!masked.contains("xyz"));
    }

    #[test]
    fn normalize_unifies_protocols_credentials_and_case() {
        let expected = "github.com/acme/demo";
        assert_eq!(
            normalize_addr("https://ghp_secret@github.com/Acme/Demo.git"),
            expected
        );
        assert_eq!(normalize_addr("git@github.com:acme/demo.git"), expected);
        assert_eq!(normalize_addr("ssh://git@github.com/acme/demo"), expected);
        assert_eq!(normalize_addr("https://github.com/acme/demo/"), expected);
    }

    #[test]
    fn repo_name_extracts_last_path_segment() {
        assert_eq!(
            repo_name_from_remote("https://github.com/acme/demo.git"),
            Some("demo".into())
        );
        assert_eq!(
            repo_name_from_remote("git@github.com:acme/demo.git"),
            Some("demo".into())
        );
        assert_eq!(
            repo_name_from_remote("https://github.com/acme/demo?x=1"),
            Some("demo".into())
        );
        assert_eq!(
            repo_name_from_remote("https://github.com/acme/demo/"),
            Some("demo".into())
        );
        assert_eq!(repo_name_from_remote("https://github.com/"), None);
    }
}
