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

/// Paints `text` right-aligned on row `y` of `area` (hover / close pills)
/// and returns its bounding rectangle when painted.
pub(super) fn paint_right_pill(
    buf: &mut ratatui::buffer::Buffer,
    area: Rect,
    y: u16,
    text: &str,
    style: Style,
) -> Option<Rect> {
    let w = UnicodeWidthStr::width(text) as u16;
    if area.width < w + 4 {
        return None;
    }
    let start_x = area.right() - w;
    let mut x = start_x;
    for ch in text.chars() {
        let mut b = [0u8; 4];
        buf[(x, y)]
            .set_symbol(ch.encode_utf8(&mut b))
            .set_style(style);
        x += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) as u16;
    }
    Some(Rect::new(start_x, y, w, 1))
}

/// Paints a clickable `↓ New messages` badge near the bottom of a scrolled
/// timeline pane (right above the prompt box) and returns its click rect.
fn paint_new_messages_pill(
    buf: &mut ratatui::buffer::Buffer,
    area: Rect,
    hovered: bool,
) -> Option<Rect> {
    if area.height < 2 || area.width < 18 {
        return None;
    }
    let full = " ↓ New messages · Ctrl-↓ ";
    let short = " ↓ New messages ";
    let text = if area.width >= UnicodeWidthStr::width(full) as u16 + 4 {
        full
    } else if area.width >= UnicodeWidthStr::width(short) as u16 + 2 {
        short
    } else {
        return None;
    };
    let w = UnicodeWidthStr::width(text) as u16;
    let y = area.bottom() - 1;
    let x = area.x + area.width.saturating_sub(w) / 2;
    let style = if hovered {
        Style::default()
            .fg(Color::Black)
            .bg(Color::White)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    };
    let mut cx = x;
    for ch in text.chars() {
        let mut b = [0u8; 4];
        buf[(cx, y)]
            .set_symbol(ch.encode_utf8(&mut b))
            .set_style(style);
        cx += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) as u16;
    }
    Some(Rect::new(x, y, w, 1))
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
    /// Thread opened when the message action pill opens a thread.
    pub(super) target: u64,
    /// Active member associated with this message (for "Open in Agent View").
    pub(super) agent: Option<String>,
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
    pub(super) spin: &'static str,
    pub(super) mention: MentionColor<'a>,
}

/// A message's trace and Markdown rows, laid out once and reused across
/// frames (typing, scrolling, spinner ticks, hover) until the message changes.
pub(super) struct CachedBody {
    rev: u64,
    width: usize,
    expanded: bool,
    streaming: bool,
    spin: &'static str,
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
    #[cfg(test)]
    pub(super) markdown_renders: usize,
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
    /// Even while `m.streaming`, unchanged `(rev, width)` reuses the laid-out
    /// Markdown text across keystrokes, hovers, and spinner ticks.
    pub(super) fn ensure(&mut self, m: &Message, expanded: bool, accent: Color, style: &BodyStyle) {
        let frame = self.frame;
        let spin_matters = m.streaming && !m.steps.is_empty();
        if let Some(e) = self.entries.get_mut(&m.id) {
            if e.rev == m.rev
                && e.width == style.width
                && e.expanded == expanded
                && e.streaming == m.streaming
                && (!spin_matters || e.spin == style.spin)
            {
                e.seen = frame;
                return;
            }
            if e.rev == m.rev && e.width == style.width {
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
                e.expanded = expanded;
                e.streaming = m.streaming;
                e.spin = style.spin;
                e.seen = frame;
                e.trace = trace;
                e.trace_label = trace_label;
                return;
            }
        }
        #[cfg(test)]
        {
            self.renders += 1;
            self.markdown_renders += 1;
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
                spin: style.spin,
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

struct TimelinePaneState<'a> {
    target: ScrollTarget,
    bodies: &'a mut BodyCache,
    scroll_up: &'a mut usize,
    last_scroll_ctx: &'a mut ScrollPinCtx,
    new_below: &'a mut bool,
    jump_bottom_hit: &'a mut Option<Rect>,
    expanded_traces: &'a HashSet<u64>,
    /// Key distinguishing this pane's filter/channel so switching filter resets scroll pinning.
    ctx_key: String,
    empty_hint: Option<String>,
}

struct TimelineRenderEnv<'a> {
    state: &'a ChannelState,
    running: &'a BTreeMap<String, RunningTurn>,
    reply_counts: &'a HashMap<u64, usize>,
    cross_wait: Option<&'a str>,
    spinner_tick: usize,
    tools_expanded: bool,
    hover: Option<Position>,
    in_agent_view: bool,
    scroll_anchor: &'a mut Option<(ScrollTarget, u64)>,
    msg_action_hits: &'a mut Vec<MsgActionHit>,
    trace_hits: &'a mut Vec<(Rect, u64, ScrollTarget, bool)>,
}

fn render_main_timeline_pane(
    f: &mut ratatui::Frame,
    area: Rect,
    msgs: &[&Message],
    queued: &[&QueuedMessage],
    pane: TimelinePaneState<'_>,
    env: &mut TimelineRenderEnv<'_>,
) {
    if area.height == 0 || area.width < 6 {
        return;
    }
    let now_s = crate::util::now();
    let content_w = area.width.saturating_sub(3).max(1) as usize;
    let spin = SPINNER[env.spinner_tick % SPINNER.len()];
    let mention = |h: &str| mention_color(env.state, h);
    let style = BodyStyle {
        width: content_w,
        spin,
        mention: &mention,
    };
    pane.bodies.begin(env.state);
    for m in msgs {
        let expanded = env.tools_expanded ^ pane.expanded_traces.contains(&m.id);
        let accent = member_color(env.state, &m.author);
        pane.bodies.ensure(m, expanded, accent, &style);
    }
    pane.bodies.end();
    let mut rendered: Vec<RenderedMsg> = Vec::with_capacity(msgs.len() + queued.len());

    for m in msgs {
        let Some(body) = pane.bodies.get(m.id) else {
            continue;
        };
        let color = member_color(env.state, &m.author);
        let role = format_timeline_role(&m.role_tag);
        let thread_note = match m.thread_root.or(m.posted_from) {
            Some(root) => format!(" · thread #{root}"),
            None => String::new(),
        };
        let replies = if m.thread_root.is_none() {
            env.reply_counts.get(&m.id).copied().unwrap_or(0)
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
            let phase = match env.running.get(&m.author) {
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
        let agent = if env
            .state
            .members
            .get(&m.author)
            .is_some_and(|st| st.enabled)
        {
            Some(m.author.clone())
        } else if m.author == "you" || m.author == "tangent" {
            m.targets
                .iter()
                .find(|t| env.state.members.get(*t).is_some_and(|st| st.enabled))
                .cloned()
                .or_else(|| env.state.resolve_mentions(&m.text, None).into_iter().next())
        } else {
            None
        };
        rendered.push(RenderedMsg {
            target: m.thread_root.unwrap_or(m.id),
            agent,
            msg_id: Some(m.id),
            author: &m.author,
            head: Line::from(head),
            trace: &body.trace,
            text,
            color: if is_user { USER_ACCENT } else { color },
            clickable,
            user: is_user,
            expanded: env.tools_expanded ^ pane.expanded_traces.contains(&m.id),
            trace_label: &body.trace_label,
        });
    }
    for (qi, q) in queued.iter().enumerate() {
        let mut badge = String::from("  queued");
        if let Some(wait) = env.cross_wait.filter(|_| {
            q.targets
                .iter()
                .any(|t| env.state.can_write(t) && !env.running.contains_key(t))
        }) {
            badge.push_str(" · ");
            badge.push_str(wait);
        }
        if qi + 1 == queued.len() {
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
            .map(|wrapped| Line::from(Span::styled(wrapped, Style::default().fg(Color::DarkGray))))
            .collect::<Vec<_>>();
        rendered.push(RenderedMsg {
            target: 0,
            agent: None,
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

    if rendered.is_empty() {
        *pane.scroll_up = 0;
        *pane.new_below = false;
        *pane.jump_bottom_hit = None;
        if let Some(hint) = pane.empty_hint {
            let line = Line::from(Span::styled(
                format!("  {hint}"),
                Style::default().fg(Color::DarkGray),
            ));
            let y = area.y + area.height.min(1).saturating_sub(1);
            Paragraph::new(line).render_into(Rect::new(area.x, y, area.width, 1), f.buffer_mut());
        }
        return;
    }

    let mut starts = Vec::with_capacity(rendered.len());
    let mut total_rows = 0usize;
    for r in &rendered {
        starts.push(total_rows);
        total_rows += r.rows();
    }
    let max_scroll = total_rows.saturating_sub(area.height as usize);
    *pane.jump_bottom_hit = None;
    if pane.last_scroll_ctx.ctx_key != pane.ctx_key {
        *pane.last_scroll_ctx = ScrollPinCtx::default();
        *pane.new_below = false;
    }
    let cur_last_msg = msgs.last().map(|m| (m.id, m.rev)).unwrap_or((0, 0));
    let expand_changed = pane.last_scroll_ctx.tools_expanded != env.tools_expanded
        || pane.last_scroll_ctx.expanded_count != pane.expanded_traces.len();
    let prev = pane.last_scroll_ctx.clone();
    if let Some((target, id)) = *env.scroll_anchor
        && target == pane.target
        && let Some(i) = rendered.iter().position(|r| r.msg_id == Some(id))
    {
        *env.scroll_anchor = None;
        *pane.scroll_up = max_scroll.saturating_sub(starts[i].min(max_scroll));
    } else if *pane.scroll_up > 0
        && prev.scroll_up > 0
        && !expand_changed
        && let Some((anchor_id, section, sec_offset)) = prev.top_anchor
        && let Some(i) = rendered.iter().position(|r| r.msg_id == Some(anchor_id))
    {
        // Anchor directly on `(msg_id, Head|Trace|Text, offset)` + user scroll
        // delta. Anchoring `Text` past `1 + r.trace.len()` keeps the exact line
        // of prose pinned even when the anchored message's own trace folds!
        let r = &rendered[i];
        let user_delta = (*pane.scroll_up as isize) - (prev.scroll_up as isize);
        let anchored_top = match section {
            AnchorSection::Head => starts[i],
            AnchorSection::Trace => {
                if r.trace.is_empty() {
                    starts[i]
                } else {
                    starts[i] + 1 + sec_offset.min(r.trace.len().saturating_sub(1))
                }
            }
            AnchorSection::Text => {
                if r.text.is_empty() {
                    starts[i] + r.rows().saturating_sub(1)
                } else {
                    starts[i] + 1 + r.trace.len() + sec_offset.min(r.text.len().saturating_sub(1))
                }
            }
        };
        let desired_top = (anchored_top as isize - user_delta).max(0) as usize;
        *pane.scroll_up = max_scroll.saturating_sub(desired_top);
    }
    let scroll_up = (*pane.scroll_up).min(max_scroll);
    *pane.scroll_up = scroll_up;
    let top_row = max_scroll.saturating_sub(scroll_up);
    let bottom_row = top_row + area.height as usize;

    if scroll_up == 0 {
        *pane.new_below = false;
    } else if prev.last_msg_id > 0 {
        // Only raise `↓ New messages` when actual new messages or content
        // updates arrive below the viewport — never on resize/layout changes.
        let new_msg_arrived = cur_last_msg.0 > prev.last_msg_id;
        let last_msg_grew_below = cur_last_msg.0 == prev.last_msg_id
            && cur_last_msg.1 > prev.last_msg_rev
            && rendered
                .iter()
                .rposition(|r| r.msg_id == Some(cur_last_msg.0))
                .is_some_and(|i| starts[i] + rendered[i].rows() > bottom_row);
        if new_msg_arrived || last_msg_grew_below {
            *pane.new_below = true;
        }
    }
    let top_anchor = rendered
        .iter()
        .enumerate()
        .find(|(idx, r)| {
            let start = starts[*idx];
            let end = start + r.rows();
            r.msg_id.is_some() && start <= top_row && top_row < end
        })
        .and_then(|(idx, r)| {
            let off = top_row.saturating_sub(starts[idx]);
            let (sec, sec_off) = if off == 0 {
                (AnchorSection::Head, 0)
            } else if off <= r.trace.len() {
                (AnchorSection::Trace, off - 1)
            } else {
                (AnchorSection::Text, off - 1 - r.trace.len())
            };
            r.msg_id.map(|id| (id, sec, sec_off))
        });
    *pane.last_scroll_ctx = ScrollPinCtx {
        ctx_key: pane.ctx_key,
        top_anchor,
        last_msg_id: cur_last_msg.0,
        last_msg_rev: cur_last_msg.1,
        scroll_up,
        tools_expanded: env.tools_expanded,
        expanded_count: pane.expanded_traces.len(),
    };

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
        let hovered = r.clickable && env.hover.is_some_and(|p| rect.contains(p));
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
                env.trace_hits.push((hit, id, pane.target, false));
                if !expanded && env.hover.is_some_and(|p| hit.contains(p)) {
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
        if hovered {
            let y = area.y + vis_start as u16;
            let replies = env.reply_counts.get(&r.target).copied().unwrap_or(0);
            let (pill, style) = if env.in_agent_view {
                if replies > 0 {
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
                }
            } else if replies > 0 {
                let lbl = if replies == 1 {
                    " ● 1 reply ▾ ".to_string()
                } else {
                    format!(" ● {replies} replies ▾ ")
                };
                (
                    lbl,
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                let lbl = if area.width >= 36 {
                    " ⋯ Actions ▾ ".to_string()
                } else {
                    " ⋯ ▾ ".to_string()
                };
                (
                    lbl,
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )
            };
            if let Some(pill_rect) = paint_right_pill(buf, area, y, &pill, style) {
                env.msg_action_hits.push(MsgActionHit {
                    rect: pill_rect,
                    target_id: r.target,
                    msg_id: r.msg_id,
                    agent: r.agent.clone(),
                    replies,
                    direct_thread_only: env.in_agent_view,
                });
            }
        }
    }
    if let Some(idx) = sticky {
        let r = &rendered[idx];
        let hit = paint_sticky_trace(buf, area, r.author, r.trace_label, r.color);
        // The sticky trace bar covers the entire top row of `area`, so drop
        // any underlying hover action pill on that same row.
        env.msg_action_hits
            .retain(|h| !(h.rect.y == hit.y && h.rect.x >= area.x && h.rect.x < area.right()));
        if let Some(id) = r.msg_id {
            env.trace_hits.insert(0, (hit, id, pane.target, true));
        }
    }
    if *pane.scroll_up > 0 && *pane.new_below {
        let pill_y = area.bottom().saturating_sub(1);
        let hovered = env.hover.is_some_and(|p| p.y == pill_y && area.contains(p));
        *pane.jump_bottom_hit = paint_new_messages_pill(buf, area, hovered);
    }
}

impl ChannelApp {
    /// Flips one message's trace between compact and full; from the sticky
    /// pill (`reanchor = true`) also scrolls its header back into view in the
    /// exact pane that owns that trace.
    pub(super) fn toggle_trace(&mut self, id: u64, target: ScrollTarget, reanchor: bool) {
        let set = match target {
            ScrollTarget::AgentPane(idx) => match self.agent_panes.get_mut(idx) {
                Some(p) => &mut p.expanded_traces,
                None => &mut self.expanded_traces,
            },
            ScrollTarget::Main | ScrollTarget::Thread => &mut self.expanded_traces,
        };
        if !set.remove(&id) {
            set.insert(id);
        }
        if reanchor {
            self.scroll_anchor = Some((target, id));
        }
    }

    pub(super) fn draw_main_messages(&mut self, f: &mut ratatui::Frame, area: Rect) {
        if area.height == 0 || area.width < 6 {
            return;
        }
        let reply_counts = self.cached_reply_counts().clone();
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
        let msgs = self.state.main_messages();
        let ctx_key = self.state.id.clone();
        let mut env = TimelineRenderEnv {
            state: &self.state,
            running: &self.running,
            reply_counts: &reply_counts,
            cross_wait: cross_wait.as_deref(),
            spinner_tick: self.spinner_tick,
            tools_expanded: self.tools_expanded,
            hover: self.hover,
            in_agent_view: false,
            scroll_anchor: &mut self.scroll_anchor,
            msg_action_hits: &mut self.msg_action_hits,
            trace_hits: &mut self.trace_hits,
        };
        let pane = TimelinePaneState {
            target: ScrollTarget::Main,
            bodies: &mut self.main_bodies,
            scroll_up: &mut self.main_scroll_up,
            last_scroll_ctx: &mut self.main_last_scroll_ctx,
            new_below: &mut self.main_new_below,
            jump_bottom_hit: &mut self.main_jump_bottom_hit,
            expanded_traces: &self.expanded_traces,
            ctx_key,
            empty_hint: None,
        };
        render_main_timeline_pane(f, area, &msgs, &main_queued, pane, &mut env);
    }

    pub(super) fn draw_agent_panes(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let total_panes = self.agent_panes.len();
        if total_panes == 0 || area.height < 2 || area.width < 12 {
            return;
        }
        // Responsively clamp visible panes to fit the current width while
        // preserving hidden panes' filters & scroll positions for later widen.
        let vis_count = total_panes.min(self.max_agent_panes_allowed().max(1));
        for hidden in &mut self.agent_panes[vis_count..] {
            hidden.header_rect = Rect::default();
            hidden.msgs_rect = Rect::default();
            hidden.filter_hit = None;
            hidden.close_hit = None;
            hidden.jump_bottom_hit = None;
        }
        if self.active_agent_pane >= vis_count {
            self.active_agent_pane = vis_count - 1;
        }
        self.clear_visible_hidden_unread();
        let reply_counts = self.cached_reply_counts().clone();
        let cross_wait = if self
            .state
            .queued_inputs
            .iter()
            .any(|q| q.thread_root.is_none())
        {
            self.cross_writer_wait_label()
        } else {
            None
        };

        // Collect all agents isolated in visible Member panes so any `Main`
        // (`PaneFilter::All`) pane hides those agents' messages until closed.
        let isolated_agents: Vec<String> = self.agent_panes[..vis_count]
            .iter()
            .filter_map(|p| match &p.filter {
                PaneFilter::Member(m) => Some(m.clone()),
                PaneFilter::All => None,
            })
            .collect();
        let isolated_refs: Vec<&str> = isolated_agents.iter().map(String::as_str).collect();
        let isolated_key = isolated_agents.join(",");

        // Refresh per-pane filtered index cache only when `(channel_id, filter_rev)` changes
        // so streaming token deltas never re-scan the whole channel history.
        if self.agent_filter_cache.0 != self.state.id
            || self.agent_filter_cache.1 != self.state.filter_rev
        {
            self.agent_filter_cache =
                (self.state.id.clone(), self.state.filter_rev, HashMap::new());
        }
        let pane_filters: Vec<PaneFilter> = self.agent_panes[..vis_count]
            .iter()
            .map(|p| p.filter.clone())
            .collect();
        let has_visible_main = pane_filters.contains(&PaneFilter::All);
        let mut pane_indices: Vec<Vec<usize>> = Vec::with_capacity(vis_count);
        for (idx, filter) in pane_filters.iter().enumerate() {
            let include_sys = !has_visible_main && idx == 0;
            let cache_key = match filter {
                PaneFilter::All => format!("all:{isolated_key}"),
                PaneFilter::Member(m) if include_sys => format!("member_sys:{m}"),
                PaneFilter::Member(m) => format!("member:{m}"),
            };
            let idxs = self
                .agent_filter_cache
                .2
                .entry(cache_key)
                .or_insert_with(|| match filter {
                    PaneFilter::All => self.state.main_message_indices_excluding(&isolated_refs),
                    PaneFilter::Member(m) => {
                        let mut v = self.state.main_message_indices_for_agent(m);
                        if include_sys {
                            // When `Main` is hidden (e.g. `@gemini | @claude`), surface
                            // post-welcome system notices/errors in pane 0 so errors
                            // never disappear silently.
                            let mut merged = v;
                            for (mi, msg) in self.state.messages.iter().enumerate() {
                                if msg.author == "system"
                                    && msg.id > 1
                                    && (msg.thread_root.is_none() || msg.also_in_main)
                                    && !merged.contains(&mi)
                                {
                                    merged.push(mi);
                                }
                            }
                            merged.sort_unstable();
                            v = merged;
                        }
                        v
                    }
                })
                .clone();
            pane_indices.push(idxs);
        }

        let dividers = vis_count.saturating_sub(1) as u16;
        let usable_w = area.width.saturating_sub(dividers);
        let base_w = usable_w / vis_count as u16;
        let rem = usable_w % vis_count as u16;
        let divider_fg = if self.dnd {
            Color::Red
        } else {
            Color::DarkGray
        };
        let spin = SPINNER[self.spinner_tick % SPINNER.len()];

        let mut env = TimelineRenderEnv {
            state: &self.state,
            running: &self.running,
            reply_counts: &reply_counts,
            cross_wait: cross_wait.as_deref(),
            spinner_tick: self.spinner_tick,
            tools_expanded: self.tools_expanded,
            hover: self.hover,
            in_agent_view: true,
            scroll_anchor: &mut self.scroll_anchor,
            msg_action_hits: &mut self.msg_action_hits,
            trace_hits: &mut self.trace_hits,
        };

        let mut x = area.x;
        for (idx, filter) in pane_filters.iter().enumerate() {
            let w = base_w + if (idx as u16) < rem { 1 } else { 0 };
            let col = Rect::new(x, area.y, w, area.height);
            let hdr_rect = Rect::new(col.x, col.y, col.width, 1);
            let msgs_rect = Rect::new(col.x, col.y + 1, col.width, col.height.saturating_sub(1));
            let focused = self.focus == Focus::Main && idx == self.active_agent_pane;

            // Paint pane header bar: `── ▸ @claude ✎ ▾ · working… ───── [x]`
            let (label_text, accent) = match filter {
                PaneFilter::All => {
                    if isolated_agents.is_empty() {
                        ("Main ▾".to_string(), Color::White)
                    } else {
                        ("Others ▾".to_string(), Color::White)
                    }
                }
                PaneFilter::Member(m) => {
                    let baton = if env.state.can_write(m) { " ✎" } else { "" };
                    (format!("@{m}{baton} ▾"), member_color(env.state, m))
                }
            };
            let bg = if focused {
                Color::Indexed(237)
            } else {
                Color::Indexed(235)
            };
            let close_w = 5u16.min(hdr_rect.width);
            let close_rect = if hdr_rect.width >= 10 {
                Some(Rect::new(
                    hdr_rect.right() - close_w,
                    hdr_rect.y,
                    close_w,
                    1,
                ))
            } else {
                None
            };
            let lead = "── ";
            let lead_w = UnicodeWidthStr::width(lead) as u16;
            let lbl_w = UnicodeWidthStr::width(label_text.as_str()) as u16;
            let filter_max_w = hdr_rect
                .width
                .saturating_sub(lead_w + close_rect.map_or(0, |r| r.width) + 1);
            let filter_rect =
                Rect::new(hdr_rect.x + lead_w, hdr_rect.y, lbl_w.min(filter_max_w), 1);
            let filter_hovered = env.hover.is_some_and(|p| filter_rect.contains(p));
            let close_hovered =
                close_rect.is_some_and(|r| env.hover.is_some_and(|p| r.contains(p)));
            let rule_fg = if focused { accent } else { Color::DarkGray };

            {
                let buf = f.buffer_mut();
                buf.set_style(hdr_rect, Style::default().bg(bg));
                let mut name_style = Style::default()
                    .fg(accent)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD);
                if filter_hovered {
                    name_style = name_style.add_modifier(Modifier::UNDERLINED);
                }
                let shown_lbl = truncate_chars(&label_text, filter_max_w as usize);
                let mut used_w = lead_w + UnicodeWidthStr::width(shown_lbl.as_str()) as u16;
                let mut spans = vec![
                    Span::styled(lead, Style::default().fg(rule_fg).bg(bg)),
                    Span::styled(shown_lbl, name_style),
                ];
                let left_w = hdr_rect
                    .width
                    .saturating_sub(close_rect.map_or(0, |r| r.width));
                if let PaneFilter::Member(m) = filter
                    && let Some(rt) = env.running.get(m)
                {
                    let status = if rt.compacting {
                        format!("  {spin} compacting")
                    } else if rt.tool.is_some() {
                        let (v, _) = tool_verb(rt.tool.as_deref().unwrap_or(""), false);
                        format!("  {spin} {v}")
                    } else if rt.thinking {
                        format!("  {spin} thinking")
                    } else {
                        format!("  {spin} working")
                    };
                    let avail = left_w.saturating_sub(used_w + 1) as usize;
                    if avail >= 4 {
                        let shown_st = truncate_chars(&status, avail);
                        used_w += UnicodeWidthStr::width(shown_st.as_str()) as u16;
                        spans.push(Span::styled(shown_st, Style::default().fg(accent).bg(bg)));
                    }
                }
                let fill_w = left_w.saturating_sub(used_w) as usize;
                if fill_w >= 2 {
                    spans.push(Span::styled(
                        format!(" {}", "─".repeat(fill_w - 1)),
                        Style::default().fg(rule_fg).bg(bg),
                    ));
                }
                Paragraph::new(Line::from(spans))
                    .render_into(Rect::new(hdr_rect.x, hdr_rect.y, left_w, 1), buf);
                if let Some(cr) = close_rect {
                    let cst = if close_hovered {
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Red)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(Color::DarkGray).bg(bg)
                    };
                    Paragraph::new(Line::from(Span::styled(" [x] ", cst))).render_into(cr, buf);
                }
            }

            let msgs: Vec<&Message> = pane_indices[idx]
                .iter()
                .filter_map(|&i| env.state.messages.get(i))
                .collect();
            let queued: Vec<&QueuedMessage> = env
                .state
                .queued_inputs
                .iter()
                .filter(|q| {
                    q.thread_root.is_none()
                        && match filter {
                            PaneFilter::All => {
                                q.targets.is_empty()
                                    || !q
                                        .targets
                                        .iter()
                                        .all(|t| isolated_refs.contains(&t.as_str()))
                            }
                            PaneFilter::Member(m) => q.targets.iter().any(|t| t == m),
                        }
                })
                .collect();
            // Keep `ctx_key` independent of sibling panes so opening or closing
            // a 3rd pane never resets scroll pinning or `↓ New messages` here.
            let ctx_key = match filter {
                PaneFilter::All => format!("{}:main", env.state.id),
                PaneFilter::Member(m) => format!("{}:member:{m}", env.state.id),
            };
            let empty_hint = match filter {
                PaneFilter::All => Some("Other channel messages appear here".to_string()),
                PaneFilter::Member(m) => Some(format!("No messages with @{m} yet")),
            };

            let p = &mut self.agent_panes[idx];
            p.header_rect = hdr_rect;
            p.filter_hit = Some(filter_rect);
            p.close_hit = close_rect;
            p.msgs_rect = msgs_rect;
            let pane_state = TimelinePaneState {
                target: ScrollTarget::AgentPane(idx),
                bodies: &mut p.bodies,
                scroll_up: &mut p.scroll_up,
                last_scroll_ctx: &mut p.last_scroll_ctx,
                new_below: &mut p.new_below,
                jump_bottom_hit: &mut p.jump_bottom_hit,
                expanded_traces: &p.expanded_traces,
                ctx_key,
                empty_hint,
            };
            render_main_timeline_pane(f, msgs_rect, &msgs, &queued, pane_state, &mut env);

            x = x.saturating_add(w);
            if idx + 1 < vis_count {
                let buf = f.buffer_mut();
                for y in area.y..area.bottom() {
                    buf[(x, y)]
                        .set_symbol("│")
                        .set_style(Style::default().fg(divider_fg));
                }
                x = x.saturating_add(1);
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
            self.live_strip_hits.push((row_rect, thread_root, name));
        }
    }

    pub(super) fn draw_main_input(&mut self, f: &mut ratatui::Frame, area: Rect) {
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
        let (_, prompt_w) = self.main_prompt_spans();
        let text_rows = area.height.saturating_sub(1) as usize;
        // Put a compact clickable `effort: <lvl> ▾` control right on the
        // prompt's top divider line so effort is accessible from the prompt
        // area without touching who you're talking to.
        let targets = self.main_draft_targets();
        let effort_label = if let [one] = targets.as_slice()
            && let Some(m) = self.state.members.get(one)
        {
            let lvl = options::effort_value(m.kind, &m.options)
                .map(str::to_string)
                .or_else(|| {
                    options::effort_info(m.kind, &m.command, &m.model).and_then(|i| i.default)
                });
            match lvl {
                Some(l) => format!(" effort: {l} ▾ "),
                None => " effort ▾ ".to_string(),
            }
        } else {
            " effort ▾ ".to_string()
        };
        let eff_w = UnicodeWidthStr::width(effort_label.as_str()) as u16;
        let divider_line = if area.width >= eff_w + 8 {
            let trail = 2u16;
            let lead = area.width.saturating_sub(eff_w + trail);
            let pill_rect = Rect::new(area.x + lead, area.y, eff_w, 1);
            self.prompt_effort_hit = Some(pill_rect);
            let hovered = self.hover.is_some_and(|p| pill_rect.contains(p));
            let mut pill_style = if self.effort.open {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else if hovered {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(Color::Gray)
            };
            if hovered && self.effort.open {
                pill_style = pill_style.add_modifier(Modifier::UNDERLINED);
            }
            Line::from(vec![
                Span::styled("─".repeat(lead as usize), Style::default().fg(border_fg)),
                Span::styled(effort_label, pill_style),
                Span::styled("─".repeat(trail as usize), Style::default().fg(border_fg)),
            ])
        } else {
            Line::from(Span::styled(
                "─".repeat(area.width as usize),
                Style::default().fg(border_fg),
            ))
        };
        let mut lines = vec![divider_line];
        if text_rows > 0 {
            let (wrapped, cur_row, _) = wrap_input_lines(
                prompt_w,
                &self.main_input.text,
                self.main_input.cursor,
                area.width as usize,
            );
            let scroll = cur_row.saturating_sub(text_rows.saturating_sub(1));
            if scroll == 0 && prompt_w > 0 {
                let hit_w = (prompt_w as u16).min(area.width);
                self.prompt_target_hit = Some(Rect::new(area.x, area.y + 1, hit_w, 1));
            }
            let (prompt_spans, _) = self.main_prompt_spans();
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
        // (msg_id, head_start, head_rows, trace_rows, text_rows)
        let mut heads: Vec<(u64, usize, usize, usize, usize)> = Vec::new();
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
            let head_start = rows.len();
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
            let head_rows = rows.len().saturating_sub(head_start).max(1);
            let trace_rows = body.trace.len();
            let text_rows = body.text.len();
            heads.push((m.id, head_start, head_rows, trace_rows, text_rows));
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
        let total_rows = rows.len();
        let max_scroll = total_rows.saturating_sub(area.height as usize);
        self.thread_jump_bottom_hit = None;
        let thread_ctx_key = format!("{}:thread:{root_id}", self.state.id);
        if self.thread_last_scroll_ctx.ctx_key != thread_ctx_key {
            self.thread_last_scroll_ctx = ScrollPinCtx::default();
            self.thread_new_below = false;
        }
        let cur_last_reply = self
            .state
            .thread_replies(root_id)
            .last()
            .map(|m| (m.id, m.rev))
            .unwrap_or((0, 0));
        let expand_changed = self.thread_last_scroll_ctx.tools_expanded != self.tools_expanded
            || self.thread_last_scroll_ctx.expanded_count != self.expanded_traces.len();
        let prev = self.thread_last_scroll_ctx.clone();
        if let Some((ScrollTarget::Thread, id)) = self.scroll_anchor {
            self.scroll_anchor = None;
            if let Some(&(_, head, ..)) = heads.iter().find(|(mid, ..)| *mid == id) {
                self.thread_scroll_up = max_scroll.saturating_sub(head.min(max_scroll));
            }
        } else if self.thread_scroll_up > 0
            && prev.scroll_up > 0
            && !expand_changed
            && let Some((anchor_id, section, sec_offset)) = prev.top_anchor
            && let Some(&(_, start, head_rows, trace_rows, text_rows)) =
                heads.iter().find(|(mid, ..)| *mid == anchor_id)
        {
            let user_delta = (self.thread_scroll_up as isize) - (prev.scroll_up as isize);
            let anchored_top = match section {
                AnchorSection::Head => start + sec_offset.min(head_rows.saturating_sub(1)),
                AnchorSection::Trace => {
                    if trace_rows == 0 {
                        start
                    } else {
                        start + head_rows + sec_offset.min(trace_rows.saturating_sub(1))
                    }
                }
                AnchorSection::Text => {
                    if text_rows == 0 {
                        start + head_rows + trace_rows
                    } else {
                        start + head_rows + trace_rows + sec_offset.min(text_rows.saturating_sub(1))
                    }
                }
            };
            let desired_top = (anchored_top as isize - user_delta).max(0) as usize;
            self.thread_scroll_up = max_scroll.saturating_sub(desired_top);
        }
        let scroll_up = self.thread_scroll_up.min(max_scroll);
        self.thread_scroll_up = scroll_up;
        let top = max_scroll.saturating_sub(scroll_up);
        let bottom = top + area.height as usize;

        if scroll_up == 0 {
            self.thread_new_below = false;
        } else if prev.last_msg_id > 0 {
            let new_msg_arrived = cur_last_reply.0 > prev.last_msg_id;
            let last_msg_grew_below = cur_last_reply.0 == prev.last_msg_id
                && cur_last_reply.1 > prev.last_msg_rev
                && heads
                    .iter()
                    .rposition(|(mid, ..)| *mid == cur_last_reply.0)
                    .is_some_and(|pos| {
                        let end = heads.get(pos + 1).map_or(total_rows, |h| h.1);
                        end > bottom
                    });
            if new_msg_arrived || last_msg_grew_below {
                self.thread_new_below = true;
            }
        }
        let top_anchor = heads
            .iter()
            .enumerate()
            .find(|(pos, (_, start, ..))| {
                let end = heads.get(*pos + 1).map_or(total_rows, |h| h.1);
                *start <= top && top < end
            })
            .map(|(_, &(mid, start, head_rows, trace_rows, _))| {
                let off = top.saturating_sub(start);
                if off < head_rows {
                    (mid, AnchorSection::Head, off)
                } else if off < head_rows + trace_rows {
                    (mid, AnchorSection::Trace, off - head_rows)
                } else {
                    (mid, AnchorSection::Text, off - head_rows - trace_rows)
                }
            });
        self.thread_last_scroll_ctx = ScrollPinCtx {
            ctx_key: thread_ctx_key,
            top_anchor,
            last_msg_id: cur_last_reply.0,
            last_msg_rev: cur_last_reply.1,
            scroll_up,
            tools_expanded: self.tools_expanded,
            expanded_count: self.expanded_traces.len(),
        };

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
                self.trace_hits
                    .push((row_rect, id, ScrollTarget::Thread, false));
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
            self.trace_hits
                .insert(0, (hit, *id, ScrollTarget::Thread, true));
        }
        if self.thread_scroll_up > 0 && self.thread_new_below {
            let pill_y = area.bottom().saturating_sub(1);
            let hovered = self
                .hover
                .is_some_and(|p| p.y == pill_y && area.contains(p));
            self.thread_jump_bottom_hit = paint_new_messages_pill(buf, area, hovered);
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
