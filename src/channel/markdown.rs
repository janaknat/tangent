//! Markdown rendering and text wrapping.

use super::*;

/// Looks up the colour of an `@handle` in message text; see [`mention_color`].
pub(super) type MentionColor<'a> = &'a dyn Fn(&str) -> Option<Color>;

/// Colour of an `@handle` in message text: `@all` in green, active members in
/// their own colour, anything else unstyled.
pub(super) fn mention_color(state: &ChannelState, handle: &str) -> Option<Color> {
    match handle {
        "all" => Some(Color::Green),
        h if state.members.contains_key(h) => Some(member_color(state, h)),
        _ => None,
    }
}

/// Returns true when `line` is a Markdown table separator row like `|---|---|`
/// or `| :--- | ---: |`.
pub(super) fn is_md_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('|') || !t.contains('-') {
        return false;
    }
    let cells = split_md_table_row(t);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let ct = c.trim();
            !ct.is_empty()
                && ct.chars().all(|ch| ch == '-' || ch == ':' || ch == ' ')
                && ct.contains('-')
        })
}

/// Splits one Markdown table row (`| a | b |`) into trimmed cell strings.
pub(super) fn split_md_table_row(line: &str) -> Vec<String> {
    let mut t = line.trim();
    if let Some(rest) = t.strip_prefix('|') {
        t = rest;
    }
    if let Some(rest) = t.strip_suffix('|') {
        t = rest;
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
        } else if c == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

pub(super) fn spans_display_width(spans: &[(String, Style)]) -> usize {
    spans.iter().map(|(s, _)| s.width()).sum()
}

pub(super) fn line_display_width(line: &Line) -> usize {
    line.spans.iter().map(|s| s.content.width()).sum()
}

/// Renders a Markdown table with Unicode box-drawing borders, aligned column
/// widths, inline formatting inside cells, and clean multi-line cell wrapping
/// when the table exceeds `body_w`.
pub(super) fn render_md_table(
    header_cells: &[String],
    body_rows: &[Vec<String>],
    body_w: usize,
    indent: &str,
    mention: MentionColor,
    out: &mut Vec<Line<'static>>,
) {
    let ncols = header_cells
        .len()
        .max(body_rows.iter().map(Vec::len).max().unwrap_or(0));
    if ncols == 0 {
        return;
    }
    let parse_row = |cells: &[String], is_header: bool| -> Vec<Vec<(String, Style)>> {
        (0..ncols)
            .map(|c| {
                let raw = cells.get(c).map(String::as_str).unwrap_or("");
                let mut runs = parse_inline_markdown(raw, mention);
                if is_header {
                    for (_, st) in &mut runs {
                        if st.fg.is_none() {
                            *st = st.fg(Color::Cyan);
                        }
                        *st = st.add_modifier(Modifier::BOLD);
                    }
                }
                runs
            })
            .collect()
    };
    let parsed_header = parse_row(header_cells, true);
    let parsed_body: Vec<Vec<Vec<(String, Style)>>> =
        body_rows.iter().map(|r| parse_row(r, false)).collect();

    let mut col_w = vec![3usize; ncols];
    for c in 0..ncols {
        col_w[c] = col_w[c].max(spans_display_width(&parsed_header[c]));
        for r in &parsed_body {
            col_w[c] = col_w[c].max(spans_display_width(&r[c]));
        }
    }
    // Overhead per table: `│ ` + cell + ` ` per column (3 cols each) + closing `│` (1).
    let overhead = 1 + ncols * 3;
    let max_content = body_w.saturating_sub(overhead).max(ncols * 3);
    while col_w.iter().sum::<usize>() > max_content {
        if let Some((idx, &w)) = col_w.iter().enumerate().max_by_key(|(_, w)| *w)
            && w > 4
        {
            col_w[idx] -= 1;
        } else {
            break;
        }
    }

    let border_style = Style::default().fg(Color::DarkGray);
    let make_border = |left: &str, mid: &str, right: &str| -> Line<'static> {
        let mut s = String::from(indent);
        s.push_str(left);
        for (i, &w) in col_w.iter().enumerate() {
            if i > 0 {
                s.push_str(mid);
            }
            s.push_str(&"─".repeat(w + 2));
        }
        s.push_str(right);
        Line::from(Span::styled(s, border_style))
    };

    let render_row = |row: &[Vec<(String, Style)>], out: &mut Vec<Line<'static>>| {
        let wrapped_cols: Vec<Vec<Line<'static>>> = (0..ncols)
            .map(|c| wrap_styled_spans(row[c].clone(), col_w[c], ""))
            .collect();
        let row_h = wrapped_cols.iter().map(Vec::len).max().unwrap_or(1);
        for sub in 0..row_h {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if !indent.is_empty() {
                spans.push(Span::styled(indent.to_string(), border_style));
            }
            spans.push(Span::styled("│", border_style));
            for c in 0..ncols {
                spans.push(Span::raw(" "));
                let used = if let Some(cell_line) = wrapped_cols[c].get(sub) {
                    let w = line_display_width(cell_line);
                    spans.extend(cell_line.spans.clone());
                    w
                } else {
                    0
                };
                let pad = col_w[c].saturating_sub(used);
                spans.push(Span::raw(" ".repeat(pad + 1)));
                spans.push(Span::styled("│", border_style));
            }
            out.push(Line::from(spans));
        }
    };

    out.push(make_border("┌", "┬", "┐"));
    render_row(&parsed_header, out);
    out.push(make_border("├", "┼", "┤"));
    for row in &parsed_body {
        render_row(row, out);
    }
    out.push(make_border("└", "┴", "┘"));
}

pub(super) fn is_md_hr(trimmed: &str) -> bool {
    let s: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    s.len() >= 3
        && (s.chars().all(|c| c == '-')
            || s.chars().all(|c| c == '*')
            || s.chars().all(|c| c == '_'))
}

/// Parses a Markdown bullet (`- `, `* `, `+ `) or numbered list (`1. `) prefix,
/// returning `(leading_spaces, marker_display, rest_text)`.
pub(super) fn parse_md_list_item(raw: &str) -> Option<(usize, String, &str)> {
    let lead = raw.len() - raw.trim_start_matches(' ').len();
    let rest = &raw[lead..];
    if let Some(after) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        return Some((lead, "• ".to_string(), after));
    }
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && digits <= 3
        && rest.as_bytes().get(digits) == Some(&b'.')
        && rest.as_bytes().get(digits + 1) == Some(&b' ')
    {
        return Some((lead, format!("{}. ", &rest[..digits]), &rest[digits + 2..]));
    }
    None
}

/// Renders a message body with rich Markdown: aligned Unicode tables, fenced
/// code blocks with diff highlighting, headings, horizontal rules, hanging
/// bullet/numbered lists, blockquotes, links, inline `` `code` ``, `**bold**`,
/// `*italic*`, `~~strike~~`, and `@mentions`.
pub(super) fn render_markdown_lines(
    text: &str,
    width: usize,
    indent: &str,
    mention: MentionColor,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut in_code = false;
    let body_w = width.saturating_sub(indent.width()).max(1);
    let all_lines: Vec<&str> = text.lines().collect();
    let mut li = 0usize;

    while li < all_lines.len() {
        let raw = all_lines[li];
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            let lang = trimmed.trim_start_matches('`').trim();
            let rule_label = if in_code && !lang.is_empty() {
                format!("─ {lang} ")
            } else {
                String::new()
            };
            let rule_w = body_w.min(48).saturating_sub(rule_label.width());
            out.push(Line::from(Span::styled(
                format!("{indent}{rule_label}{}", "─".repeat(rule_w)),
                Style::default().fg(Color::DarkGray),
            )));
            li += 1;
            continue;
        }
        if in_code {
            let style = if raw.starts_with('+') && !raw.starts_with("+++") {
                Style::default().fg(Color::Green)
            } else if raw.starts_with('-') && !raw.starts_with("---") {
                Style::default().fg(Color::Red)
            } else if raw.starts_with("@@") {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(Color::Indexed(152))
            };
            for w in wrap_text(raw, body_w) {
                out.push(Line::from(Span::styled(format!("{indent}{w}"), style)));
            }
            li += 1;
            continue;
        }
        // Markdown table: header row + `|---|---|` separator + body rows.
        if raw.contains('|') && li + 1 < all_lines.len() && is_md_table_separator(all_lines[li + 1])
        {
            let header = split_md_table_row(raw);
            li += 2;
            let mut rows = Vec::new();
            while li < all_lines.len() {
                let r = all_lines[li];
                if r.trim().is_empty() || !r.contains('|') {
                    break;
                }
                rows.push(split_md_table_row(r));
                li += 1;
            }
            render_md_table(&header, &rows, body_w, indent, mention, &mut out);
            continue;
        }
        if is_md_hr(trimmed) {
            out.push(Line::from(Span::styled(
                format!("{indent}{}", "─".repeat(body_w.min(64))),
                Style::default().fg(Color::DarkGray),
            )));
            li += 1;
            continue;
        }
        if let Some((level, heading_text)) = trimmed
            .strip_prefix("#### ")
            .map(|t| (4, t))
            .or_else(|| trimmed.strip_prefix("### ").map(|t| (3, t)))
            .or_else(|| trimmed.strip_prefix("## ").map(|t| (2, t)))
            .or_else(|| trimmed.strip_prefix("# ").map(|t| (1, t)))
        {
            let hcolor = if level <= 2 {
                Color::Cyan
            } else {
                Color::White
            };
            let mut runs = parse_inline_markdown(heading_text, mention);
            for (_, st) in &mut runs {
                if st.fg.is_none() {
                    *st = st.fg(hcolor);
                }
                *st = st.add_modifier(Modifier::BOLD);
            }
            out.extend(wrap_styled_spans(runs, body_w, indent));
            li += 1;
            continue;
        }
        if let Some(quote_text) = trimmed
            .strip_prefix("> ")
            .or_else(|| (trimmed == ">").then_some(""))
        {
            let mut runs = parse_inline_markdown(quote_text, mention);
            for (_, st) in &mut runs {
                if st.fg.is_none() {
                    *st = st.fg(Color::Gray);
                }
                *st = st.add_modifier(Modifier::ITALIC);
            }
            let q_indent = format!("{indent}▎ ");
            out.extend(wrap_styled_spans(
                runs,
                width.saturating_sub(q_indent.width()).max(1),
                &q_indent,
            ));
            li += 1;
            continue;
        }
        if raw.starts_with("@@ ") {
            let st = Style::default().fg(Color::Cyan);
            for w in wrap_text(raw, body_w) {
                out.push(Line::from(Span::styled(format!("{indent}{w}"), st)));
            }
            li += 1;
            continue;
        }
        if let Some((lead, marker, rest)) = parse_md_list_item(raw) {
            let prefix = format!("{indent}{}{marker}", " ".repeat(lead));
            let cont = format!("{indent}{}", " ".repeat(lead + marker.width()));
            let item_w = width.saturating_sub(prefix.width()).max(1);
            let runs = parse_inline_markdown(rest, mention);
            let wrapped = wrap_styled_spans(runs, item_w, "");
            for (wi, mut line) in wrapped.into_iter().enumerate() {
                let mut spans = Vec::with_capacity(line.spans.len() + 2);
                if wi == 0 {
                    if !indent.is_empty() || lead > 0 {
                        spans.push(Span::raw(format!("{indent}{}", " ".repeat(lead))));
                    }
                    spans.push(Span::styled(
                        marker.clone(),
                        Style::default().fg(Color::DarkGray),
                    ));
                } else {
                    spans.push(Span::raw(cont.clone()));
                }
                spans.append(&mut line.spans);
                out.push(Line::from(spans));
            }
            li += 1;
            continue;
        }
        let spans = parse_inline_markdown(raw, mention);
        out.extend(wrap_styled_spans(spans, body_w, indent));
        li += 1;
    }
    out
}

/// `mention` gives the colour for an `@handle` (lower-cased, no `@`), or
/// `None` to leave it as plain text.
pub(super) fn parse_inline_markdown(s: &str, mention: MentionColor) -> Vec<(String, Style)> {
    let chars: Vec<char> = s.chars().collect();
    let mut out: Vec<(String, Style)> = Vec::new();
    let mut buf = String::new();
    let mut i = 0;

    let flush = |buf: &mut String, out: &mut Vec<(String, Style)>| {
        if !buf.is_empty() {
            out.push((std::mem::take(buf), Style::default()));
        }
    };

    while i < chars.len() {
        // Inline `code`
        if chars[i] == '`'
            && let Some(end) = chars[i + 1..].iter().position(|&c| c == '`')
            && end > 0
        {
            flush(&mut buf, &mut out);
            let code: String = chars[i + 1..i + 1 + end].iter().collect();
            out.push((code, Style::default().fg(Color::Cyan)));
            i = i + 2 + end;
            continue;
        }
        // Markdown link `[label](url)` -> clean underlined `label` (hiding noisy file:// URLs)
        if chars[i] == '['
            && let Some(rel_close) = chars[i + 1..].iter().position(|&c| c == ']')
            && rel_close > 0
            && chars.get(i + 1 + rel_close + 1) == Some(&'(')
            && let Some(rel_paren) = chars[i + 2 + rel_close + 1..]
                .iter()
                .position(|&c| c == ')')
            && rel_paren > 0
        {
            let label: String = chars[i + 1..i + 1 + rel_close].iter().collect();
            let url: String = chars[i + 3 + rel_close..i + 3 + rel_close + rel_paren]
                .iter()
                .collect();
            if url.contains("://") || url.starts_with('/') || url.starts_with('#') {
                flush(&mut buf, &mut out);
                out.push((
                    label,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::UNDERLINED),
                ));
                i = i + 4 + rel_close + rel_paren;
                continue;
            }
        }
        // **bold** (supports inner `code` spans like **`Ctrl-6`**)
        if i + 1 < chars.len()
            && chars[i] == '*'
            && chars[i + 1] == '*'
            && let Some(end) = (i + 2..chars.len().saturating_sub(1))
                .find(|&j| chars[j] == '*' && chars[j + 1] == '*')
            && end > i + 2
        {
            flush(&mut buf, &mut out);
            let inner: String = chars[i + 2..end].iter().collect();
            for (seg, mut st) in parse_inline_markdown(&inner, mention) {
                st = st.add_modifier(Modifier::BOLD);
                out.push((seg, st));
            }
            i = end + 2;
            continue;
        }
        // ~~strikethrough~~
        if i + 1 < chars.len()
            && chars[i] == '~'
            && chars[i + 1] == '~'
            && let Some(end) = (i + 2..chars.len().saturating_sub(1))
                .find(|&j| chars[j] == '~' && chars[j + 1] == '~')
            && end > i + 2
        {
            flush(&mut buf, &mut out);
            let inner: String = chars[i + 2..end].iter().collect();
            out.push((
                inner,
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::CROSSED_OUT),
            ));
            i = end + 2;
            continue;
        }
        // *italic* (single asterisk, not whitespace immediately inside)
        if chars[i] == '*'
            && chars
                .get(i + 1)
                .is_some_and(|c| *c != '*' && !c.is_whitespace())
            && let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '*')
            && rel_end > 0
            && !chars[i + rel_end].is_whitespace()
        {
            flush(&mut buf, &mut out);
            let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
            out.push((inner, Style::default().add_modifier(Modifier::ITALIC)));
            i = i + 2 + rel_end;
            continue;
        }
        // @mention highlighting
        if chars[i] == '@'
            && (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
            && i + 1 < chars.len()
            && is_handle_char(chars[i + 1])
        {
            let mut j = i + 1;
            while j < chars.len() && is_handle_char(chars[j]) {
                j += 1;
            }
            let handle: String = chars[i + 1..j].iter().collect();
            let hl = handle.to_ascii_lowercase();
            if let Some(c) = mention(&hl) {
                flush(&mut buf, &mut out);
                let tok: String = chars[i..j].iter().collect();
                out.push((tok, Style::default().fg(c).add_modifier(Modifier::BOLD)));
                i = j;
                continue;
            }
        }
        buf.push(chars[i]);
        i += 1;
    }
    flush(&mut buf, &mut out);
    if out.is_empty() {
        out.push((String::new(), Style::default()));
    }
    out
}

/// Splits `chars` into rows at most `width` terminal columns wide, as
/// `(start, end)` char ranges. Rows break at whitespace (which is dropped at
/// the break); a word is split only when it is wider than a whole row. Leading
/// whitespace on the first row (indentation) is kept.
pub(super) fn wrap_ranges(chars: &[char], width: usize) -> Vec<(usize, usize)> {
    let width = width.max(1);
    let char_w = |c: char| UnicodeWidthChar::width(c).unwrap_or(0);
    let mut rows = Vec::new();
    let (mut start, mut end, mut row_w) = (0usize, 0usize, 0usize);
    let mut i = 0;
    while i < chars.len() {
        let space = chars[i].is_whitespace();
        let mut j = i;
        while j < chars.len() && chars[j].is_whitespace() == space {
            j += 1;
        }
        let tok_w: usize = chars[i..j].iter().map(|&c| char_w(c)).sum();
        if row_w + tok_w <= width {
            end = j;
            row_w += tok_w;
        } else if space {
            if row_w > 0 {
                rows.push((start, end));
            }
            (start, end, row_w) = (j, j, 0);
        } else {
            if row_w > 0 {
                let mut e = end;
                while e > start && chars[e - 1].is_whitespace() {
                    e -= 1;
                }
                rows.push((start, e));
                (start, row_w) = (i, 0);
            }
            if tok_w <= width {
                row_w = tok_w;
            } else {
                for (k, &c) in chars.iter().enumerate().take(j).skip(i) {
                    let cw = char_w(c);
                    if row_w + cw > width && row_w > 0 {
                        rows.push((start, k));
                        (start, row_w) = (k, 0);
                    }
                    row_w += cw;
                }
            }
            end = j;
        }
        i = j;
    }
    rows.push((start, end));
    rows
}

/// Word-wraps styled runs to `width` columns, prefixing every row with `indent`.
pub(super) fn wrap_styled_spans(
    spans: Vec<(String, Style)>,
    width: usize,
    indent: &str,
) -> Vec<Line<'static>> {
    let mut chars: Vec<char> = Vec::new();
    let mut styles: Vec<Style> = Vec::new();
    for (text, style) in &spans {
        for c in text.chars() {
            chars.push(c);
            styles.push(*style);
        }
    }
    wrap_ranges(&chars, width)
        .into_iter()
        .map(|(start, end)| {
            let mut row: Vec<Span<'static>> = Vec::new();
            if !indent.is_empty() {
                row.push(Span::styled(
                    indent.to_string(),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            let mut k = start;
            while k < end {
                let style = styles[k];
                let mut run = String::new();
                while k < end && styles[k] == style {
                    run.push(chars[k]);
                    k += 1;
                }
                row.push(Span::styled(run, style));
            }
            Line::from(row)
        })
        .collect()
}

/// Word-wraps `s` to rows at most `width` terminal columns wide.
pub(super) fn wrap_text(s: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    wrap_ranges(&chars, width)
        .into_iter()
        .map(|(start, end)| chars[start..end].iter().collect())
        .collect()
}
