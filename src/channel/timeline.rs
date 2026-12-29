//! Main and thread timelines: messages, live strip and inputs.

use super::*;
use std::borrow::Cow;
use std::collections::HashMap;

/// Background tint, rail and header pill colour for the user's own messages,
/// so they stand out when scanning long agent replies.
pub(super) const USER_TINT: Color = Color::Indexed(236);

pub(super) const USER_ACCENT: Color = Color::Indexed(75);

pub(super) const STICKY_TINT: Color = Color::Indexed(237);

/// Formats a message's `role_tag` for the TUI timeline header so the write
/// baton `✎` sits cleanly outside parentheses with a trailing breathing space
/// (matching the header pills, since `✎` overflows slightly right in many
/// monospace terminal fonts).
fn format_timeline_role(role_tag: &str) -> String {
    let clean = role_tag.trim();
    if clean.is_empty() {
        String::new()
    } else if clean == "✎" {
        " ✎ ".into()
    } else if let Some(provider) = clean.strip_suffix('✎').map(str::trim) {
        if provider.is_empty() {
            " ✎ ".into()
        } else {
            format!(" ({provider}) ✎ ")
        }
    } else {
        format!(" ({clean})")
    }
}

pub(super) fn user_pill() -> Span<'static> {
    Span::styled(
        " you ",
        Style::default()
            .fg(Color::Black)
            .bg(USER_ACCENT)
            .add_modifier(Modifier::BOLD),
    )
}

/// One-line summary of a message's trace, e.g. `3 steps · 4.2s`.
pub(super) fn trace_summary(m: &Message) -> String {
    let all: Vec<&TraceStep> = m.steps.iter().collect();
    let s = summarize_stage_children(&all);
    if s.is_empty() { "details".into() } else { s }
}

/// Clickable first row of an expanded trace.
pub(super) fn trace_collapse_line(summary: &str, indent: &str, accent: Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{indent}▾ "), Style::default().fg(accent)),
        Span::styled(
            format!("{summary} · hide"),
            Style::default().fg(Color::DarkGray),
        ),
    ])
}

/// Paints `text` right-aligned on row `y` of `area` (hover / close pills).
pub(super) fn paint_right_pill(
    buf: &mut ratatui::buffer::Buffer,
    area: Rect,
    y: u16,
    text: &str,
    style: Style,
) {
    let w = UnicodeWidthStr::width(text) as u16;
    if area.width < w + 4 {
        return;
    }
    let mut x = area.right() - w;
    for ch in text.chars() {
        let mut b = [0u8; 4];
        buf[(x, y)]
            .set_symbol(ch.encode_utf8(&mut b))
            .set_style(style);
        x += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) as u16;
    }
}

/// Pinned top row while an expanded trace's header is scrolled out of view:
/// `▾ @member · summary` with a `▾ Close` pill. Returns its click rect.
pub(super) fn paint_sticky_trace(
    buf: &mut ratatui::buffer::Buffer,
    area: Rect,
    author: &str,
    summary: &str,
    color: Color,
) -> Rect {
    let row = Rect::new(area.x, area.y, area.width, 1);
    for x in row.left()..row.right() {
        buf[(x, row.y)].reset();
    }
    buf.set_style(row, Style::default().bg(STICKY_TINT));
    buf[(row.x, row.y)]
        .set_symbol("▎")
        .set_style(Style::default().fg(color));
    Paragraph::new(Line::from(vec![
        Span::styled("▾ ", Style::default().fg(color)),
        Span::styled(
            format!("@{author}"),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" · {summary}"), Style::default().fg(Color::Gray)),
    ]))
    .render_into(
        Rect::new(row.x + 2, row.y, row.width.saturating_sub(2), 1),
        buf,
    );
    paint_right_pill(
        buf,
        row,
        row.y,
        " ▾ Close ",
        Style::default()
            .fg(Color::Black)
            .bg(color)
            .add_modifier(Modifier::BOLD),
    );
    row
}

/// Per-row flags for the side-thread pane.
#[derive(Clone, Copy, Default)]
pub(super) struct ThreadRow {
    /// Row of the user's own message (tinted).
    pub(super) user: bool,
    /// Clicking the row toggles this message's trace.
    pub(super) toggle: Option<u64>,
}

/// A main-timeline entry laid out for drawing: a header row, then the trace
/// and text rows borrowed from the [`BodyCache`].
pub(super) struct RenderedMsg<'a> {
    /// Thread opened when the message is clicked.
    pub(super) target: u64,
    /// `None` for pre-delivery queued messages.
    pub(super) msg_id: Option<u64>,
    pub(super) author: &'a str,
    pub(super) head: Line<'static>,
    pub(super) trace: &'a [Line<'static>],
    pub(super) text: Cow<'a, [Line<'static>]>,
    pub(super) color: Color,
    pub(super) clickable: bool,
    pub(super) user: bool,
    pub(super) expanded: bool,
    pub(super) trace_label: &'a str,
}

impl RenderedMsg<'_> {
    pub(super) fn rows(&self) -> usize {
        1 + self.trace.len() + self.text.len()
    }

    pub(super) fn line(&self, row: usize) -> Option<&Line<'static>> {
        let Some(i) = row.checked_sub(1) else {
            return Some(&self.head);
        };
        self.trace
            .get(i)
            .or_else(|| self.text.get(i.checked_sub(self.trace.len())?))
    }

    /// Trace rows as `(start, end, expanded)`.
    pub(super) fn trace_rows(&self) -> Option<(usize, usize, bool)> {
        (!self.trace.is_empty()).then(|| (1, 1 + self.trace.len(), self.expanded))
    }
}

/// What a message body is laid out with, besides the message itself.
pub(super) struct BodyStyle<'a> {
    pub(super) width: usize,
    pub(super) spin: &'a str,
    pub(super) mention: MentionColor<'a>,
}

/// A message's trace and Markdown rows, laid out once and reused across
/// frames (scrolling, spinner ticks, hover) until the message changes.
pub(super) struct CachedBody {
    rev: u64,
    width: usize,
    expanded: bool,
    /// Streaming bodies move every frame, so they are never reused.
    streaming: bool,
    seen: u64,
    /// Trace rows, led by the `▾ … · hide` row when expanded; empty if none.
    pub(super) trace: Vec<Line<'static>>,
    pub(super) trace_label: String,
    pub(super) text: Vec<Line<'static>>,
}

/// One pane's [`CachedBody`]s by message id. Colours depend on the channel's
/// roster, so a new channel or member set starts over; bodies not drawn in a
/// frame are dropped.
#[derive(Default)]
pub(super) struct BodyCache {
    scope: u64,
    frame: u64,
    entries: HashMap<u64, CachedBody>,
    #[cfg(test)]
    pub(super) renders: usize,
}

impl BodyCache {
    /// Starts a frame for `state`.
    pub(super) fn begin(&mut self, state: &ChannelState) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        state.id.hash(&mut h);
        for name in state.members.keys() {
            name.hash(&mut h);
        }
        let scope = h.finish();
        if scope != self.scope {
            self.entries.clear();
            self.scope = scope;
        }
        self.frame += 1;
    }

    /// Lays out `m` unless its cached body is still current.
    pub(super) fn ensure(&mut self, m: &Message, expanded: bool, accent: Color, style: &BodyStyle) {
        let frame = self.frame;
        if let Some(e) = self.entries.get_mut(&m.id)
            && !e.streaming
            && !m.streaming
            && e.rev == m.rev
            && e.width == style.width
            && e.expanded == expanded
        {
            e.seen = frame;
            return;
        }
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let mut trace = render_trace_lines(
            &m.steps,
            expanded,
            m.streaming,
            style.spin,
            style.width,
            "",
            accent,
        );
        let trace_label = trace_summary(m);
        if expanded && !trace.is_empty() {
            trace.insert(0, trace_collapse_line(&trace_label, "", accent));
        }
        let trimmed = m.text.trim_end_matches('\n');
        let text = if trimmed.is_empty() {
            Vec::new()
        } else {
            render_markdown_lines(trimmed, style.width, "", style.mention)
        };
        self.entries.insert(
            m.id,
            CachedBody {
                rev: m.rev,
                width: style.width,
                expanded,
                streaming: m.streaming,
                seen: frame,
                trace,
                trace_label,
                text,
            },
        );
    }

    /// Drops bodies not laid out or reused this frame.
    pub(super) fn end(&mut self) {
        let frame = self.frame;
        self.entries.retain(|_, e| e.seen == frame);
    }

    pub(super) fn get(&self, id: u64) -> Option<&CachedBody> {
        self.entries.get(&id)
    }
}

impl ChannelApp {
    /// Flips one message's trace between compact and full; from the sticky
    /// pill (`anchor = Some(in_thread)`) also scrolls its header back into view.
    pub(super) fn toggle_trace(&mut self, id: u64, anchor: Option<bool>) {
        if !self.expanded_traces.remove(&id) {
            self.expanded_traces.insert(id);
        }
        if let Some(in_thread) = anchor {
            self.scroll_anchor = Some((in_thread, id));
        }
    }

    pub(super) fn draw_main_messages(&mut self, f: &mut ratatui::Frame, area: Rect) {
        if area.height == 0 || area.width < 6 {
            return;
        }
        let reply_counts = self.cached_reply_counts().clone();
        let msgs = self.state.main_messages();
        let now_s = crate::util::now();
        let content_w = area.width.saturating_sub(3).max(1) as usize;
        let spin = SPINNER[self.spinner_tick % SPINNER.len()];
        let mention = |h: &str| mention_color(&self.state, h);
        let style = BodyStyle {
            width: content_w,
            spin,
            mention: &mention,
        };
        self.main_bodies.begin(&self.state);
        for m in &msgs {
            let expanded = self.tools_expanded ^ self.expanded_traces.contains(&m.id);
            let accent = member_color(&self.state, &m.author);
            self.main_bodies.ensure(m, expanded, accent, &style);
        }
        self.main_bodies.end();
        let mut rendered: Vec<RenderedMsg> = Vec::with_capacity(msgs.len());

        for m in &msgs {
            let Some(body) = self.main_bodies.get(m.id) else {
                continue;
            };
            let color = member_color(&self.state, &m.author);
            let role = format_timeline_role(&m.role_tag);
            let thread_note = match m.thread_root.or(m.posted_from) {
                Some(root) => format!(" · thread #{root}"),
                None => String::new(),
            };
            let replies = if m.thread_root.is_none() {
                reply_counts.get(&m.id).copied().unwrap_or(0)
            } else {
                0
            };
            let is_user = m.author == "you";
            let mut head = vec![
                if is_user {
                    user_pill()
                } else {
                    Span::styled(
                        m.author.clone(),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    )
                },
                Span::styled(
                    format!("{role}{thread_note} · {}", ago(m.time, now_s)),
                    Style::default().fg(Color::DarkGray),
                ),
            ];
            if m.streaming {
                let phase = match self.running.get(&m.author) {
                    Some(r) if r.tool.is_some() => {
                        let (verb, _) = tool_verb(r.tool.as_deref().unwrap_or(""), false);
                        format!("  {spin} {verb}…")
                    }
                    Some(r) if r.thinking => format!("  {spin} thinking…"),
                    _ => format!("  {spin} working…"),
                };
                head.push(Span::styled(phase, Style::default().fg(color)));
            } else if let Some(stats) = &m.stats {
                let compact = stats.format_compact();
                if !compact.is_empty() {
                    head.push(Span::styled(
                        format!(" · {compact}"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
            }
            if replies > 0 {
                let rlbl = if replies == 1 {
                    "  ● 1 reply".to_string()
                } else {
                    format!("  ● {replies} replies")
                };
                head.push(Span::styled(
                    rlbl,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            let text = if body.text.is_empty() && !m.streaming && m.steps.is_empty() {
                Cow::Owned(vec![Line::from("")])
            } else {
                Cow::Borrowed(body.text.as_slice())
            };
            let clickable = m.author != "system" && !m.streaming;
            rendered.push(RenderedMsg {
                target: m.thread_root.unwrap_or(m.id),
                msg_id: Some(m.id),
                author: &m.author,
                head: Line::from(head),
                trace: &body.trace,
                text,
                color: if is_user { USER_ACCENT } else { color },
                clickable,
                user: is_user,
                expanded: self.tools_expanded ^ self.expanded_traces.contains(&m.id),
                trace_label: &body.trace_label,
            });
        }
        // Render pre-delivery queued messages for main at the bottom so the user
        // can see them and press ↑ to edit or drop them before delivery.
        let main_queued: Vec<&QueuedMessage> = self
            .state
            .queued_inputs
            .iter()
            .filter(|q| q.thread_root.is_none())
            .collect();
        let cross_wait = if main_queued.is_empty() {
            None
        } else {
            self.cross_writer_wait_label()
        };
        for (qi, q) in main_queued.iter().enumerate() {
            let mut badge = String::from("  queued");
            // Only blame the other channel when a writer target is idle here,
            // i.e. it's actually the cross-channel lock holding this message.
            if let Some(wait) = cross_wait.as_deref().filter(|_| {
                q.targets
                    .iter()
                    .any(|t| self.state.can_write(t) && !self.running.contains_key(t))
            }) {
                badge.push_str(" · ");
                badge.push_str(wait);
            }
            if qi + 1 == main_queued.len() {
                badge.push_str(" · ↑ to edit");
            }
            let head = Line::from(vec![
                Span::styled(
                    "you",
                    Style::default()
                        .fg(Color::Indexed(75))
                        .add_modifier(Modifier::DIM),
                ),
                Span::styled(badge, Style::default().fg(TANGERINE_COLOR)),
            ]);
            let text = wrap_text(&q.text, content_w)
                .into_iter()
                .map(|wrapped| {
                    Line::from(Span::styled(wrapped, Style::default().fg(Color::DarkGray)))
                })
                .collect::<Vec<_>>();
            rendered.push(RenderedMsg {
                target: 0,
                msg_id: None,
                author: "you",
                head,
                trace: &[],
                text: Cow::Owned(text),
                color: Color::DarkGray,
                clickable: false,
                user: false,
                expanded: false,
                trace_label: "",
            });
        }

        // Flatten tightly with no blank spacer row between comments.
        let mut starts = Vec::with_capacity(rendered.len());
        let mut total_rows = 0usize;
        for r in &rendered {
            starts.push(total_rows);
            total_rows += r.rows();
        }
        let max_scroll = total_rows.saturating_sub(area.height as usize);
        if let Some((false, id)) = self.scroll_anchor {
            self.scroll_anchor = None;
            if let Some(i) = rendered.iter().position(|r| r.msg_id == Some(id)) {
                self.main_scroll_up = max_scroll - starts[i].min(max_scroll);
            }
        }
        let scroll_up = self.main_scroll_up.min(max_scroll);
        self.main_scroll_up = scroll_up;
        let top_row = max_scroll.saturating_sub(scroll_up);
        let bottom_row = top_row + area.height as usize;

        let buf = f.buffer_mut();
        let mut sticky: Option<usize> = None;
        for (idx, r) in rendered.iter().enumerate() {
            let start = starts[idx];
            let end = start + r.rows();
            if end <= top_row || start >= bottom_row {
                continue;
            }
            let vis_start = start.max(top_row) - top_row;
            let vis_end = end.min(bottom_row) - top_row;
            let rect = Rect::new(
                area.x,
                area.y + vis_start as u16,
                area.width,
                (vis_end - vis_start) as u16,
            );
            let hovered = r.clickable && self.hover.is_some_and(|p| rect.contains(p));
            if r.clickable {
                self.msg_hits.push((rect, r.target));
            }
            let rail_fg = if hovered { Color::White } else { r.color };
            let rail = if r.user { "▌" } else { "▎" };
            for row in vis_start..vis_end {
                let y = area.y + row as u16;
                if r.user {
                    buf.set_style(
                        Rect::new(area.x, y, area.width, 1),
                        Style::default().bg(USER_TINT),
                    );
                }
                buf[(area.x, y)]
                    .set_symbol(rail)
                    .set_style(Style::default().fg(rail_fg));
                let line_idx = top_row + row - start;
                if let Some(line) = r.line(line_idx) {
                    let line_area = Rect::new(area.x + 2, y, area.width.saturating_sub(2), 1);
                    Paragraph::new(line.clone()).render_into(line_area, buf);
                }
            }
            // Trace click targets: the whole compact trace expands it; an
            // expanded trace collapses from its `▾ … · hide` first row.
            if let (Some((ts, te, expanded)), Some(id)) = (r.trace_rows(), r.msg_id) {
                let (a_start, a_end) = (start + ts, start + te);
                let hit_end = if expanded { a_start + 1 } else { a_end };
                let (h0, h1) = (a_start.max(top_row), hit_end.min(bottom_row));
                if h0 < h1 {
                    let hit = Rect::new(
                        area.x,
                        area.y + (h0 - top_row) as u16,
                        area.width,
                        (h1 - h0) as u16,
                    );
                    self.trace_hits.push((hit, id, None));
                    if !expanded && self.hover.is_some_and(|p| hit.contains(p)) {
                        paint_right_pill(
                            buf,
                            area,
                            hit.y,
                            " ▸ show details ",
                            Style::default().fg(Color::Black).bg(r.color),
                        );
                    }
                }
                if expanded && a_start < top_row && top_row < a_end {
                    sticky = Some(idx);
                }
            }
            // Top-right hover pill.
            if hovered && start >= top_row {
                let y = area.y + vis_start as u16;
                let replies = reply_counts.get(&r.target).copied().unwrap_or(0);
                let (pill, style) = if replies > 0 {
                    let lbl = if replies == 1 {
                        " ● 1 reply ".to_string()
                    } else {
                        format!(" ● {replies} replies ")
                    };
                    (
                        lbl,
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    (
                        " ↳ Thread ".to_string(),
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    )
                };
                paint_right_pill(buf, area, y, &pill, style);
            }
        }
        if let Some(idx) = sticky {
            let r = &rendered[idx];
            let hit = paint_sticky_trace(buf, area, r.author, r.trace_label, r.color);
            if let Some(id) = r.msg_id {
                self.trace_hits.insert(0, (hit, id, Some(false)));
            }
        }
    }

    /// Pinned 1-row-per-agent live activity dock right above the main input
    /// box when 2+ agents are running concurrently (0 rows when 0–1 running).
    /// Keeps every concurrent agent visible at eye level even when another
    /// streaming turn or scrollback moves the timeline above.
    pub(super) fn draw_live_strip(&mut self, f: &mut ratatui::Frame, area: Rect) {
        if area.height < 2 || area.width < 10 {
            return;
        }
        let buf = f.buffer_mut();
        let spin = SPINNER[self.spinner_tick % SPINNER.len()];
        let title = format!("─ Live ({}) ", self.running.len());
        let title_w = UnicodeWidthStr::width(title.as_str());
        let fill = "─".repeat((area.width as usize).saturating_sub(title_w));
        Paragraph::new(Line::from(Span::styled(
            format!("{title}{fill}"),
            Style::default().fg(Color::DarkGray),
        )))
        .render_into(Rect::new(area.x, area.y, area.width, 1), buf);

        let max_rows = area.height.saturating_sub(1) as usize;
        struct LiveRow {
            name: String,
            msg_id: u64,
            thread_root: Option<u64>,
            tool: Option<String>,
            thinking: bool,
            secs: u64,
        }
        let entries: Vec<LiveRow> = self
            .running
            .iter()
            .take(max_rows)
            .map(|(name, r)| LiveRow {
                name: name.clone(),
                msg_id: r.msg_id,
                thread_root: r.thread_root,
                tool: r.tool.clone(),
                thinking: r.thinking,
                secs: r.started.elapsed().as_secs(),
            })
            .collect();

        for (
            i,
            LiveRow {
                name,
                msg_id,
                thread_root,
                tool,
                thinking,
                secs,
            },
        ) in entries.into_iter().enumerate()
        {
            let y = area.y + 1 + i as u16;
            let row_rect = Rect::new(area.x, y, area.width, 1);
            let hovered = self.hover.is_some_and(|p| row_rect.contains(p));
            let color = member_color(&self.state, &name);

            let stage_info = self.state.get_msg(msg_id).and_then(|m| {
                let (_, stages, _) = build_stage_accordion(&m.steps)?;
                let done = stages
                    .iter()
                    .filter(|s| s.status == PlanStatus::Done)
                    .count();
                let active = stages
                    .iter()
                    .find(|s| s.status == PlanStatus::InProgress)
                    .or_else(|| stages.iter().find(|s| s.status == PlanStatus::Pending));
                active.map(|s| format!("{}/{} {}", done, stages.len(), s.title))
            });

            let phase = if let Some(ref t) = tool {
                let (verb, _) = tool_verb(t, false);
                let target = self
                    .state
                    .get_msg(msg_id)
                    .and_then(|m| {
                        m.steps.iter().rev().find_map(|s| match s {
                            TraceStep::Tool(tc) if !tc.done || tc.name == *t => Some(tc),
                            _ => None,
                        })
                    })
                    .map(|tc| short_step_target(&tc.summary))
                    .filter(|s| !s.is_empty());
                match target {
                    Some(tgt) => format!("{verb} {tgt}"),
                    None => verb,
                }
            } else if thinking {
                "thinking…".to_string()
            } else {
                "working…".to_string()
            };

            let thread_tag = thread_root
                .map(|r| format!(" · thread #{r}"))
                .unwrap_or_default();
            let elapsed = format!(" · {secs}s");
            let name_prefix = format!(" {spin} @{name}");
            let used = UnicodeWidthStr::width(name_prefix.as_str())
                + UnicodeWidthStr::width(thread_tag.as_str())
                + UnicodeWidthStr::width(elapsed.as_str())
                + 3;
            let avail = (area.width as usize).saturating_sub(used).max(8);

            let detail = match stage_info {
                Some(st) => format!("{st} · {phase}"),
                None => phase,
            };
            let detail_shown = truncate_chars(&detail, avail);

            let mut name_style = Style::default().fg(color).add_modifier(Modifier::BOLD);
            if hovered {
                name_style = name_style.add_modifier(Modifier::UNDERLINED);
            }
            let mut spans = vec![
                Span::styled(format!(" {spin} "), Style::default().fg(color)),
                Span::styled(format!("@{name}"), name_style),
            ];
            if !thread_tag.is_empty() {
                spans.push(Span::styled(
                    thread_tag,
                    Style::default().fg(Color::DarkGray),
                ));
            }
            spans.push(Span::styled("  ", Style::default()));
            spans.push(Span::styled(detail_shown, Style::default().fg(Color::Gray)));
            spans.push(Span::styled(elapsed, Style::default().fg(Color::DarkGray)));
            Paragraph::new(Line::from(spans)).render_into(row_rect, buf);
            self.live_strip_hits.push((row_rect, thread_root));
        }
    }

    pub(super) fn draw_main_input(&self, f: &mut ratatui::Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let border_fg = if self.dnd {
            Color::Red
        } else if self.focus == Focus::Main {
            self.target_color()
        } else {
            Color::DarkGray
        };
        let (prompt_spans, prompt_w) = self.main_prompt_spans();
        let text_rows = area.height.saturating_sub(1) as usize;
        let mut lines = vec![Line::from(Span::styled(
            "─".repeat(area.width as usize),
            Style::default().fg(border_fg),
        ))];
        if text_rows > 0 {
            let (wrapped, cur_row, _) = wrap_input_lines(
                prompt_w,
                &self.main_input.text,
                self.main_input.cursor,
                area.width as usize,
            );
            let scroll = cur_row.saturating_sub(text_rows.saturating_sub(1));
            for (idx, chunk) in wrapped.iter().enumerate().skip(scroll).take(text_rows) {
                if idx == 0 {
                    let mut spans = prompt_spans.clone();
                    spans.push(Span::raw(chunk.clone()));
                    lines.push(Line::from(spans));
                } else {
                    lines.push(Line::from(format!("  {chunk}")));
                }
            }
        }
        f.render_widget(Paragraph::new(lines), area);
    }

    pub(super) fn draw_thread_header(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let focused = self.focus == Focus::Thread;
        let style = if focused {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let title = match self.open_thread {
            Some(root) => format!(" Thread #{root} (read-only)"),
            None => " Thread (read-only)".to_string(),
        };
        f.render_widget(Paragraph::new(title).style(style), area);
        if area.width >= 14 {
            let post_btn = Rect::new(area.right() - 10, area.y, 6, 1);
            let hovered = self.hover.is_some_and(|p| post_btn.contains(p));
            let pst = if hovered {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray).bg(Color::Indexed(236))
            };
            let buf = f.buffer_mut();
            for (i, ch) in " post ".chars().enumerate() {
                let mut s = [0u8; 4];
                buf[(post_btn.x + i as u16, post_btn.y)]
                    .set_symbol(ch.encode_utf8(&mut s))
                    .set_style(pst);
            }
            self.thread_post_hit = Some(post_btn);
        }
        if area.width >= 5 {
            let btn = Rect::new(area.right() - 3, area.y, 3, 1);
            let hovered = self.hover.is_some_and(|p| btn.contains(p));
            let bst = if hovered {
                Style::default()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            let buf = f.buffer_mut();
            for (i, ch) in " x ".chars().enumerate() {
                let mut s = [0u8; 4];
                buf[(btn.x + i as u16, btn.y)]
                    .set_symbol(ch.encode_utf8(&mut s))
                    .set_style(bst);
            }
            self.thread_close_hit = Some(btn);
        }
    }

    pub(super) fn draw_thread_messages(
        &mut self,
        f: &mut ratatui::Frame,
        area: Rect,
        root_id: u64,
    ) {
        if area.height == 0 || area.width < 4 {
            return;
        }
        // Every row is wrapped here with an optional per-author color rail, so
        // the row count is exact and the newest reply is always reachable.
        // Reference cached trace/body lines by `(msg_id, idx)` instead of
        // cloning every off-screen line before viewport clipping.
        enum ThreadRowLine {
            Owned(Line<'static>),
            Trace { msg_id: u64, idx: usize },
            Text { msg_id: u64, idx: usize },
        }
        let full_w = area.width as usize;
        let content_w = area.width.saturating_sub(2).max(1) as usize;
        // (line, rail colour, row flags)
        let mut rows: Vec<(ThreadRowLine, Option<Color>, ThreadRow)> = Vec::new();
        // Expanded traces, for the sticky collapse pill:
        // (msg id, author, colour, trace start row, trace end row, summary).
        let mut blocks: Vec<(u64, String, Color, usize, usize, String)> = Vec::new();
        let mut heads: Vec<(u64, usize)> = Vec::new();
        if let Some(root) = self.state.get_msg(root_id) {
            let rcolor = member_color(&self.state, &root.author);
            for line in wrap_styled_spans(
                vec![(
                    format!("{}:", root.author),
                    Style::default().fg(rcolor).add_modifier(Modifier::BOLD),
                )],
                content_w,
                "",
            ) {
                rows.push((
                    ThreadRowLine::Owned(line),
                    Some(rcolor),
                    ThreadRow::default(),
                ));
            }
            let quote_style = Style::default()
                .fg(Color::Gray)
                .add_modifier(Modifier::ITALIC);
            for raw in root.text.lines() {
                for line in wrap_styled_spans(vec![(raw.to_string(), quote_style)], content_w, "") {
                    rows.push((
                        ThreadRowLine::Owned(line),
                        Some(rcolor),
                        ThreadRow::default(),
                    ));
                }
            }
            rows.push((
                ThreadRowLine::Owned(Line::from(Span::styled(
                    "─".repeat(full_w),
                    Style::default().fg(Color::DarkGray),
                ))),
                None,
                ThreadRow::default(),
            ));
        }
        let replies = self.state.thread_replies(root_id);
        if replies.is_empty() {
            for line in wrap_styled_spans(
                vec![(
                    " No replies yet — type below to start the thread.".to_string(),
                    Style::default().fg(Color::DarkGray),
                )],
                full_w,
                "",
            ) {
                rows.push((ThreadRowLine::Owned(line), None, ThreadRow::default()));
            }
        }
        let spin = SPINNER[self.spinner_tick % SPINNER.len()];
        let mention = |h: &str| mention_color(&self.state, h);
        let style = BodyStyle {
            width: content_w,
            spin,
            mention: &mention,
        };
        let reply_color = |m: &Message| {
            if m.author == "you" {
                USER_ACCENT
            } else {
                member_color(&self.state, &m.author)
            }
        };
        self.thread_bodies.begin(&self.state);
        for m in &replies {
            let expanded = self.tools_expanded ^ self.expanded_traces.contains(&m.id);
            self.thread_bodies
                .ensure(m, expanded, reply_color(m), &style);
        }
        self.thread_bodies.end();
        for m in &replies {
            let Some(body) = self.thread_bodies.get(m.id) else {
                continue;
            };
            let is_user = m.author == "you";
            let color = reply_color(m);
            let flags = ThreadRow {
                user: is_user,
                toggle: None,
            };
            heads.push((m.id, rows.len()));
            let role = format_timeline_role(&m.role_tag);
            let mut h = vec![if is_user {
                user_pill()
            } else {
                Span::styled(
                    format!("{}{role}", m.author),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )
            }];
            if m.streaming {
                let phase = match self.running.get(&m.author) {
                    Some(r) if r.tool.is_some() => {
                        let (verb, _) = tool_verb(r.tool.as_deref().unwrap_or(""), false);
                        format!(" {spin} {verb}…")
                    }
                    Some(r) if r.thinking => format!(" {spin} thinking…"),
                    _ => format!(" {spin}"),
                };
                h.push(Span::styled(phase, Style::default().fg(color)));
            } else if let Some(stats) = &m.stats {
                let compact = stats.format_compact();
                if !compact.is_empty() {
                    h.push(Span::styled(
                        format!(" · {compact}"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
            }
            let head = h
                .into_iter()
                .map(|s| (s.content.into_owned(), s.style))
                .collect();
            for line in wrap_styled_spans(head, content_w, "") {
                rows.push((ThreadRowLine::Owned(line), Some(color), flags));
            }
            let trace_expanded = self.tools_expanded ^ self.expanded_traces.contains(&m.id);
            if !body.trace.is_empty() {
                let start = rows.len();
                let toggle = ThreadRow {
                    toggle: Some(m.id),
                    ..flags
                };
                // Expanded: only the leading `▾ … · hide` row collapses it.
                for idx in 0..body.trace.len() {
                    let row_flags = if !trace_expanded || idx == 0 {
                        toggle
                    } else {
                        flags
                    };
                    rows.push((
                        ThreadRowLine::Trace { msg_id: m.id, idx },
                        Some(color),
                        row_flags,
                    ));
                }
                if trace_expanded {
                    blocks.push((
                        m.id,
                        m.author.clone(),
                        color,
                        start,
                        rows.len(),
                        body.trace_label.clone(),
                    ));
                }
            }
            for idx in 0..body.text.len() {
                rows.push((
                    ThreadRowLine::Text { msg_id: m.id, idx },
                    Some(color),
                    flags,
                ));
            }
        }
        let thread_queued: Vec<&QueuedMessage> = self
            .state
            .queued_inputs
            .iter()
            .filter(|q| q.thread_root == Some(root_id))
            .collect();
        for (qi, q) in thread_queued.iter().enumerate() {
            rows.push((
                ThreadRowLine::Owned(Line::from(Span::styled(
                    if qi + 1 == thread_queued.len() {
                        "you · queued · ↑ to edit"
                    } else {
                        "you · queued"
                    },
                    Style::default().fg(TANGERINE_COLOR),
                ))),
                Some(Color::DarkGray),
                ThreadRow::default(),
            ));
            for wrapped in wrap_text(&q.text, content_w) {
                rows.push((
                    ThreadRowLine::Owned(Line::from(Span::styled(
                        wrapped,
                        Style::default().fg(Color::DarkGray),
                    ))),
                    Some(Color::DarkGray),
                    ThreadRow::default(),
                ));
            }
        }
        let max_scroll = rows.len().saturating_sub(area.height as usize);
        if let Some((true, id)) = self.scroll_anchor {
            self.scroll_anchor = None;
            if let Some(&(_, head)) = heads.iter().find(|(mid, _)| *mid == id) {
                self.thread_scroll_up = max_scroll - head.min(max_scroll);
            }
        }
        let scroll_up = self.thread_scroll_up.min(max_scroll);
        self.thread_scroll_up = scroll_up;
        let top = max_scroll.saturating_sub(scroll_up);

        let buf = f.buffer_mut();
        for (i, (row_line, rail_color, flags)) in rows
            .into_iter()
            .skip(top)
            .take(area.height as usize)
            .enumerate()
        {
            let y = area.y + i as u16;
            let row_rect = Rect::new(area.x, y, area.width, 1);
            if flags.user {
                buf.set_style(row_rect, Style::default().bg(USER_TINT));
            }
            if let Some(id) = flags.toggle {
                self.trace_hits.push((row_rect, id, None));
            }
            let target_area = if let Some(color) = rail_color {
                buf[(area.x, y)]
                    .set_symbol(if flags.user { "▌" } else { "▎" })
                    .set_style(Style::default().fg(color));
                Rect::new(area.x + 2, y, area.width.saturating_sub(2), 1)
            } else {
                row_rect
            };
            match row_line {
                ThreadRowLine::Owned(line) => Paragraph::new(line).render_into(target_area, buf),
                ThreadRowLine::Trace { msg_id, idx } => {
                    if let Some(line) = self
                        .thread_bodies
                        .get(msg_id)
                        .and_then(|b| b.trace.get(idx))
                    {
                        Paragraph::new(line.clone()).render_into(target_area, buf);
                    }
                }
                ThreadRowLine::Text { msg_id, idx } => {
                    if let Some(line) = self.thread_bodies.get(msg_id).and_then(|b| b.text.get(idx))
                    {
                        Paragraph::new(line.clone()).render_into(target_area, buf);
                    }
                }
            }
        }
        if let Some((id, author, color, _, _, label)) = blocks
            .iter()
            .find(|(_, _, _, start, end, _)| *start < top && top < *end)
        {
            let hit = paint_sticky_trace(buf, area, author, label, *color);
            self.trace_hits.insert(0, (hit, *id, Some(true)));
        }
    }

    pub(super) fn draw_thread_input(&self, f: &mut ratatui::Frame, area: Rect) {
        if area.height == 0 {
            return;
        }
        let accent =
            self.color_for_targets(&self.state.resolve_user_targets(&self.thread_input.text));
        let border_fg = if self.dnd {
            Color::Red
        } else if self.focus == Focus::Thread {
            accent
        } else {
            Color::DarkGray
        };
        let text_rows = area.height.saturating_sub(1) as usize;
        let mut lines = vec![Line::from(Span::styled(
            "─".repeat(area.width as usize),
            Style::default().fg(border_fg),
        ))];
        if text_rows > 0 {
            let (wrapped, cur_row, _) = wrap_input_lines(
                3,
                &self.thread_input.text,
                self.thread_input.cursor,
                area.width as usize,
            );
            let scroll = cur_row.saturating_sub(text_rows.saturating_sub(1));
            for (idx, chunk) in wrapped.iter().enumerate().skip(scroll).take(text_rows) {
                if idx == 0 {
                    lines.push(Line::from(vec![
                        Span::styled(" > ", Style::default().fg(accent)),
                        Span::raw(chunk.clone()),
                    ]));
                } else {
                    lines.push(Line::from(format!("  {chunk}")));
                }
            }
        }
        f.render_widget(Paragraph::new(lines), area);
    }

    pub(super) fn draw_thread_footer(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let checked =
            self.thread_also_main || self.thread_input.text.trim_start().starts_with("<< ");
        let label = if checked {
            " [x] Send to main channel also "
        } else {
            " [ ] Send to main channel also "
        };
        let style = if checked {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        let base = Style::default().fg(Color::DarkGray);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(label, style),
                Span::styled(" (<< )", base),
            ]))
            .style(base),
            area,
        );
        let w = (label.chars().count() as u16).min(area.width);
        self.checkbox_hit = Some(Rect::new(area.x, area.y, w, 1));
    }
}
