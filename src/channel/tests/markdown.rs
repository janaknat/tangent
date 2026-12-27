use super::*;

#[test]
fn wrap_breaks_at_spaces() {
    assert_eq!(wrap_text("hello world foo", 11), vec!["hello world", "foo"]);
    assert_eq!(wrap_text("hello world foo", 13), vec!["hello world", "foo"]);
    assert_eq!(wrap_text("a b", 1), vec!["a", "b"]);
    assert_eq!(wrap_text("", 10), vec![""]);
    assert_eq!(wrap_text("    let x = 1;", 40), vec!["    let x = 1;"]);
}

#[test]
fn wrap_splits_only_overlong_words() {
    assert_eq!(wrap_text("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    assert_eq!(
        wrap_text("ok abcdefghij", 4),
        vec!["ok", "abcd", "efgh", "ij"]
    );
}

#[test]
fn wrap_never_exceeds_width_with_wide_chars() {
    let text = "日本語のテキスト 😀😀 wrap the 中文字符 tests 🎉done with mixed width";
    let words: Vec<&str> = text.split_whitespace().collect();
    for w in 2..30 {
        let rows = wrap_text(text, w);
        for row in &rows {
            assert!(
                row.width() <= w,
                "width {w}: {row:?} is {} wide",
                row.width()
            );
        }
        let joined: String = rows.concat();
        assert_eq!(
            joined.replace(' ', ""),
            words.concat(),
            "width {w} lost text"
        );
        // A word that fits on a row is never split across rows.
        for word in &words {
            if word.width() <= w {
                assert!(
                    rows.iter()
                        .any(|r| r.split_whitespace().any(|x| x == *word)),
                    "width {w}: {word:?} was split: {rows:?}"
                );
            }
        }
    }
}

#[test]
fn styled_wrap_keeps_styles_and_indent() {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let rows = wrap_styled_spans(
        vec![
            ("hello ".into(), Style::default()),
            ("big world".into(), bold),
        ],
        9,
        "  ",
    );
    let texts: Vec<String> = rows.iter().map(row_text).collect();
    assert_eq!(texts, vec!["  hello big", "  world"]);
    assert_eq!(rows[0].spans[2].style, bold);
    assert_eq!(rows[1].spans[1].style, bold);
}

#[test]
fn markdown_renders_aligned_tables_links_headings_rules_and_bold_code() {
    let none = |_: &str| None;
    let md = "\
### Shortcuts

See [mod.rs](file:///home/visor/source/tangent/src/channel/mod.rs#L10) for *details*.

| Action | Key |
|---|---|
| Previous channel | **`Ctrl-6`** |
| Next channel | **`Alt-]`** |

---
- First bullet item
> Quoted note";
    let lines = render_markdown_lines(md, 70, "", &none);
    let rendered: Vec<String> = lines.iter().map(row_text).collect();
    let joined = rendered.join("\n");

    // Heading strips ### and renders text cleanly.
    assert!(
        joined.contains("Shortcuts") && !joined.contains("### "),
        "{joined}"
    );
    // Link strips raw file:// URL and shows label.
    assert!(joined.contains("See mod.rs for details."), "{joined}");
    assert!(!joined.contains("file://"), "{joined}");
    // Table renders Unicode box borders, aligned rows, and bold-code without raw backticks/asterisks.
    assert!(
        joined.contains("┌") && joined.contains("├") && joined.contains("└"),
        "{joined}"
    );
    assert!(joined.contains("│ Previous channel │ Ctrl-6 │"), "{joined}");
    assert!(joined.contains("│ Next channel     │ Alt-]  │"), "{joined}");
    assert!(!joined.contains("**`"), "{joined}");
    // Bullet and blockquote render clean glyphs.
    assert!(joined.contains("• First bullet item"), "{joined}");
    assert!(joined.contains("▎ Quoted note"), "{joined}");
    // Table lines never exceed width.
    for l in &rendered {
        assert!(l.width() <= 70, "row too wide ({}): {l:?}", l.width());
    }
}
