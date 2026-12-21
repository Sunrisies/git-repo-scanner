// 表格/CSV/Markdown 输出辅助：宽度对齐、字节/百分比格式化、CSV 转义。

use crate::github::LanguageShare;

pub(crate) fn display_width(s: &str) -> usize {
    s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

pub(crate) fn pad(s: &str, w: usize) -> String {
    let d = display_width(s);
    if d >= w {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(w - d))
    }
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KIB {
        format!("{bytes} B")
    } else if b < KIB * KIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < KIB * KIB * KIB {
        format!("{:.1} MiB", b / (KIB * KIB))
    } else {
        format!("{:.2} GiB", b / (KIB * KIB * KIB))
    }
}

pub(crate) fn format_percent(percent: f64, decimals: usize) -> String {
    format!("{percent:.decimals$}%")
}

/// 语言占比摘要，如 `Rust 85.0% (1.2 MiB), Shell 15.0% (200.0 KiB)`。
pub(crate) fn language_share_label(languages: &[LanguageShare], max_items: usize) -> String {
    if languages.is_empty() {
        return "—".into();
    }
    let mut parts: Vec<String> = languages
        .iter()
        .take(max_items)
        .map(|l| {
            format!(
                "{} {} ({})",
                l.name,
                format_percent(l.percent, 1),
                format_bytes(l.bytes)
            )
        })
        .collect();
    if languages.len() > max_items {
        parts.push(format!("…另 {} 种", languages.len() - max_items));
    }
    parts.join(", ")
}

pub(crate) fn visibility_label(is_private: bool) -> &'static str {
    if is_private { "private" } else { "public" }
}

/// RFC4180 风格 CSV 字段：含逗号/引号/换行时用双引号包裹并把引号翻倍。
pub(crate) fn csv_field(value: &str) -> String {
    if value
        .chars()
        .any(|c| c == ',' || c == '"' || c == '\n' || c == '\r')
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

pub(crate) fn csv_row(fields: &[String]) -> String {
    fields
        .iter()
        .map(|f| csv_field(f))
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn csv_document(rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    for row in rows {
        out.push_str(&csv_row(row));
        out.push('\n');
    }
    out
}

pub(crate) fn md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

/// 打印对齐表格（两列之间两个空格；中文按双宽度计算）。
pub(crate) fn print_grid(headers: &[&str], rows: &[Vec<String>]) {
    if headers.is_empty() {
        return;
    }
    let mut widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(display_width(cell));
            }
        }
    }
    let header_cells: Vec<String> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| pad(h, widths[i]))
        .collect();
    println!("{}", header_cells.join("  "));
    println!(
        "{}",
        widths
            .iter()
            .map(|w| "-".repeat(*w))
            .collect::<Vec<_>>()
            .join("  ")
    );
    for row in rows {
        let cells: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(i, c)| pad(c, widths.get(i).copied().unwrap_or(0)))
            .collect();
        println!("{}", cells.join("  "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_and_percent() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(format_percent(72.346, 2), "72.35%");
        assert_eq!(format_percent(0.0, 1), "0.0%");
    }

    #[test]
    fn csv_escapes_delimiters_and_quotes() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("a\"b"), "\"a\"\"b\"");
        assert_eq!(csv_field("a\nb"), "\"a\nb\"");
        let doc = csv_document(&[vec!["a".into(), "b,c".into()], vec!["1".into(), "2".into()]]);
        assert_eq!(doc, "a,\"b,c\"\n1,2\n");
    }

    #[test]
    fn language_share_label_limits_and_summarizes() {
        let langs = vec![
            LanguageShare {
                name: "Rust".into(),
                color: None,
                bytes: 2048,
                percent: 75.0,
            },
            LanguageShare {
                name: "Shell".into(),
                color: None,
                bytes: 512,
                percent: 25.0,
            },
        ];
        assert_eq!(
            language_share_label(&langs, 5),
            "Rust 75.0% (2.0 KiB), Shell 25.0% (512 B)"
        );
        assert_eq!(language_share_label(&langs[..1], 1), "Rust 75.0% (2.0 KiB)");
        let label = language_share_label(&langs, 1);
        assert_eq!(label, "Rust 75.0% (2.0 KiB), …另 1 种");
        assert_eq!(language_share_label(&[], 3), "—");
    }
}
