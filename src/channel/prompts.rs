//! Permission and question prompts.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuestionHit {
    Option(usize),
    Other,
    Submit,
}

#[derive(Default)]
pub(super) struct QuestionUiState {
    pub(super) q_idx: usize,
    pub(super) sel: usize,
    pub(super) checked: Vec<bool>,
    pub(super) typing_other: bool,
    pub(super) other_buf: String,
    pub(super) answers: BTreeMap<String, String>,
    pub(super) scroll: usize,
    pub(super) manual_scroll: bool,
}

impl QuestionUiState {
    pub(super) fn sync(&mut self, q: &QuestionItem) {
        if self.checked.len() != q.options.len() {
            self.checked = vec![false; q.options.len()];
        }
        self.sel = self.sel.min(q.options.len());
        if q.options.is_empty() {
            self.typing_other = true;
        }
    }

    pub(super) fn reset_question(&mut self) {
        self.sel = 0;
        self.checked.clear();
        self.typing_other = false;
        self.other_buf.clear();
        self.scroll = 0;
        self.manual_scroll = false;
    }

    pub(super) fn reset_all(&mut self) {
        *self = Self::default();
    }
}

/// Wraps potentially multi-line text into lines of at most `width` display cols,
/// preserving explicit newlines and applying `indent` on every line.
pub(super) fn wrap_prompt_lines(
    text: &str,
    width: usize,
    indent: &str,
    style: Style,
) -> Vec<Line<'static>> {
    let body_w = width.saturating_sub(UnicodeWidthStr::width(indent)).max(4);
    let mut out = Vec::new();
    for raw in text.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        for seg in wrap_text(raw, body_w) {
            out.push(Line::from(Span::styled(format!("{indent}{seg}"), style)));
        }
    }
    out
}

/// Wraps a permission command preserving inner blank lines so multi-line
/// scripts render accurately when inspected.
fn wrap_command_lines(text: &str, width: usize, indent: &str, style: Style) -> Vec<Line<'static>> {
    let body_w = width.saturating_sub(UnicodeWidthStr::width(indent)).max(4);
    let trimmed = text.trim();
    let mut out = Vec::new();
    for raw in trimmed.lines() {
        if raw.trim().is_empty() {
            out.push(Line::from(""));
        } else {
            for seg in wrap_text(raw, body_w) {
                out.push(Line::from(Span::styled(format!("{indent}{seg}"), style)));
            }
        }
    }
    out
}

/// Commands wrapping past this many lines collapse behind an inspect pill so
/// big scripts don't dominate the viewport while still showing enough context
/// (first 3 lines + last line) before approval.
const PERM_COLLAPSE_THRESHOLD: usize = 8;
const PERM_PREVIEW_HEAD: usize = 3;
const PERM_PREVIEW_TAIL: usize = 1;

/// Shared formatter for permission command bodies in both the inline prompt
/// and the background HUD modal. Returns `(lines, optional inspect-pill row index)`.
pub(super) fn build_permission_command_lines(
    text: &str,
    width: usize,
    indent: &str,
    style: Style,
    expanded: bool,
) -> (Vec<Line<'static>>, Option<usize>) {
    let wrapped = wrap_command_lines(text, width, indent, style);
    if wrapped.len() <= PERM_COLLAPSE_THRESHOLD {
        return (wrapped, None);
    }
    let pill_style = Style::default()
        .fg(Color::Cyan)
        .bg(Color::Indexed(236))
        .add_modifier(Modifier::BOLD);
    if expanded {
        let mut out = Vec::with_capacity(wrapped.len() + 1);
        out.push(Line::from(vec![
            Span::raw(indent.to_string()),
            Span::styled(
                format!(" ▾ Hide command ({} lines · i or click) ", wrapped.len()),
                pill_style,
            ),
        ]));
        out.extend(wrapped);
        (out, Some(0))
    } else {
        let hidden = wrapped
            .len()
            .saturating_sub(PERM_PREVIEW_HEAD + PERM_PREVIEW_TAIL);
        let mut out = Vec::with_capacity(PERM_PREVIEW_HEAD + 1 + PERM_PREVIEW_TAIL);
        out.extend(wrapped.iter().take(PERM_PREVIEW_HEAD).cloned());
        let pill_idx = out.len();
        out.push(Line::from(vec![
            Span::raw(indent.to_string()),
            Span::styled(
                format!(" ▸ {hidden} more lines (i or click to inspect) "),
                pill_style,
            ),
        ]));
        if let Some(last) = wrapped.last() {
            out.push(last.clone());
        }
        (out, Some(pill_idx))
    }
}

/// Option shortcut label (`[a]`..`[h]`, `[1]`..`[9]`, or `•` for 15+).
pub(super) fn question_option_badge(i: usize) -> String {
    if let Some(&k) = QUESTION_KEYS.get(i) {
        format!("[{k}]")
    } else if i < 9 {
        format!("[{}]", i + 1)
    } else {
        "•".into()
    }
}

/// Wraps one question option (`badge + label + optional description`) into one
/// or more lines so long labels/descriptions are never cut off.
pub(super) fn wrap_question_option(
    i: usize,
    opt: &runner::QuestionOption,
    checked: Option<bool>,
    active: bool,
    width: usize,
    accent: Color,
    lead_prefix: &str,
) -> Vec<Line<'static>> {
    let badge = question_option_badge(i);
    let check = match checked {
        Some(true) => "[x] ",
        Some(false) => "[ ] ",
        None => "",
    };
    let head = format!("{badge} {check}{}", opt.label);
    let full = if opt.description.is_empty() {
        head
    } else {
        format!("{head} — {}", opt.description)
    };
    let active_prefix = format!("{lead_prefix}❯ ");
    let idle_prefix = format!("{lead_prefix}  ");
    let cont_prefix = format!("{lead_prefix}    ");
    let wrap_w = width
        .saturating_sub(UnicodeWidthStr::width(cont_prefix.as_str()))
        .max(8);
    let wrapped = wrap_text(&full, wrap_w);
    let mut out = Vec::with_capacity(wrapped.len().max(1));
    for (li, seg) in wrapped.into_iter().enumerate() {
        if li == 0 {
            if active {
                out.push(Line::from(vec![
                    Span::styled(
                        active_prefix.clone(),
                        Style::default().fg(accent).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        seg,
                        Style::default().fg(accent).add_modifier(Modifier::BOLD),
                    ),
                ]));
            } else {
                out.push(Line::from(Span::styled(
                    format!("{idle_prefix}{seg}"),
                    Style::default().fg(Color::Gray),
                )));
            }
        } else {
            let st = if active {
                Style::default().fg(accent)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            out.push(Line::from(Span::styled(format!("{cont_prefix}{seg}"), st)));
        }
    }
    out
}

/// Draws the top horizontal divider rule for an inline prompt, embedding a
/// compact scroll indicator when the prompt content overflows its viewport.
fn paint_prompt_rule(
    buf: &mut ratatui::buffer::Buffer,
    area: Rect,
    color: Color,
    scroll: usize,
    avail: usize,
    total: usize,
) {
    let w = area.width as usize;
    let line = if total > avail && avail > 0 {
        let first = scroll + 1;
        let last = (scroll + avail).min(total);
        let tag = format!(" ↑↓ PgUp/PgDn or scroll ({first}-{last}/{total}) ");
        let tag_w = UnicodeWidthStr::width(tag.as_str());
        if w > tag_w + 4 {
            let left = 2;
            let right = w.saturating_sub(left + tag_w);
            Line::from(vec![
                Span::styled("─".repeat(left), Style::default().fg(color)),
                Span::styled(tag, Style::default().fg(Color::Yellow)),
                Span::styled("─".repeat(right), Style::default().fg(color)),
            ])
        } else {
            Line::from(Span::styled("─".repeat(w), Style::default().fg(color)))
        }
    } else {
        Line::from(Span::styled("─".repeat(w), Style::default().fg(color)))
    };
    Paragraph::new(line).render_into(Rect::new(area.x, area.y, area.width, 1), buf);
}

pub(super) enum QuestionAction {
    None,
    Finished(QuestionReply),
    Jump,
    Snooze,
}

pub(super) fn commit_question_answer(
    req: &QuestionRequest,
    ui: &mut QuestionUiState,
    answer: String,
) -> QuestionAction {
    let q_text = req
        .questions
        .get(ui.q_idx)
        .map(|q| q.question.clone())
        .unwrap_or_default();
    ui.answers.insert(q_text, answer);
    ui.q_idx += 1;
    ui.reset_question();
    if ui.q_idx >= req.questions.len() {
        let answers = std::mem::take(&mut ui.answers);
        ui.reset_all();
        QuestionAction::Finished(QuestionReply::Answers(answers))
    } else {
        QuestionAction::None
    }
}

pub(super) fn collect_multi_select_answer(q: &QuestionItem, ui: &QuestionUiState) -> String {
    let mut parts: Vec<String> = q
        .options
        .iter()
        .enumerate()
        .filter(|&(i, _o)| ui.checked.get(i).copied().unwrap_or(false))
        .map(|(_i, o)| o.label.clone())
        .collect();
    let other = ui.other_buf.trim();
    if !other.is_empty() {
        parts.push(other.to_string());
    }
    if parts.is_empty() && ui.sel < q.options.len() {
        parts.push(q.options[ui.sel].label.clone());
    }
    parts.join(", ")
}

pub(super) fn handle_question_key(
    req: &QuestionRequest,
    ui: &mut QuestionUiState,
    k: KeyEvent,
    allow_hud_keys: bool,
) -> QuestionAction {
    let Some(q) = req.questions.get(ui.q_idx) else {
        ui.reset_all();
        return QuestionAction::Finished(QuestionReply::Dismiss);
    };
    ui.sync(q);

    if ui.typing_other {
        match k.code {
            KeyCode::Esc => {
                if q.options.is_empty() {
                    if allow_hud_keys {
                        return QuestionAction::Snooze;
                    }
                    ui.reset_all();
                    return QuestionAction::Finished(QuestionReply::Dismiss);
                }
                ui.typing_other = false;
            }
            KeyCode::Enter => {
                let text = ui.other_buf.trim().to_string();
                if q.multi_select {
                    let ans = collect_multi_select_answer(q, ui);
                    if !ans.is_empty() {
                        return commit_question_answer(req, ui, ans);
                    }
                } else if !text.is_empty() {
                    return commit_question_answer(req, ui, text);
                }
            }
            KeyCode::Backspace
                if k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                let mut input = TextInput {
                    cursor: ui.other_buf.chars().count(),
                    text: std::mem::take(&mut ui.other_buf),
                };
                input.delete_word();
                ui.other_buf = input.text;
            }
            KeyCode::Backspace => {
                ui.other_buf.pop();
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                ui.other_buf.clear();
            }
            KeyCode::Char('w' | 'h') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                let mut input = TextInput {
                    cursor: ui.other_buf.chars().count(),
                    text: std::mem::take(&mut ui.other_buf),
                };
                input.delete_word();
                ui.other_buf = input.text;
            }
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                ui.other_buf.push(c);
            }
            _ => {}
        }
        return QuestionAction::None;
    }

    if k.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return QuestionAction::None;
    }

    let n_rows = q.options.len() + 1;
    match k.code {
        KeyCode::Up | KeyCode::Char('k') => {
            ui.sel = (ui.sel + n_rows - 1) % n_rows;
            ui.manual_scroll = false;
        }
        KeyCode::Down => {
            ui.sel = (ui.sel + 1) % n_rows;
            ui.manual_scroll = false;
        }
        KeyCode::PageUp => {
            ui.scroll = ui.scroll.saturating_sub(4);
            ui.manual_scroll = true;
        }
        KeyCode::PageDown => {
            ui.scroll = ui.scroll.saturating_add(4);
            ui.manual_scroll = true;
        }
        KeyCode::Char('j') | KeyCode::Char('J') => {
            if allow_hud_keys {
                return QuestionAction::Jump;
            }
            ui.sel = (ui.sel + 1) % n_rows;
            ui.manual_scroll = false;
        }
        KeyCode::Char('l') | KeyCode::Char('L') if allow_hud_keys => {
            return QuestionAction::Snooze;
        }
        KeyCode::Esc => {
            if allow_hud_keys {
                return QuestionAction::Snooze;
            }
            ui.reset_all();
            return QuestionAction::Finished(QuestionReply::Dismiss);
        }
        KeyCode::Char('o') | KeyCode::Char('O') => {
            ui.sel = q.options.len();
            ui.typing_other = true;
            ui.manual_scroll = false;
        }
        KeyCode::Char(' ') if q.multi_select => {
            if ui.sel < q.options.len() {
                ui.checked[ui.sel] = !ui.checked[ui.sel];
            } else {
                ui.typing_other = true;
            }
        }
        KeyCode::Enter => {
            if q.multi_select {
                let any_checked = ui.checked.iter().any(|&c| c);
                if ui.sel == q.options.len() && !any_checked && ui.other_buf.trim().is_empty() {
                    ui.typing_other = true;
                } else {
                    let ans = collect_multi_select_answer(q, ui);
                    if !ans.is_empty() {
                        return commit_question_answer(req, ui, ans);
                    }
                }
            } else if ui.sel < q.options.len() {
                return commit_question_answer(req, ui, q.options[ui.sel].label.clone());
            } else {
                ui.typing_other = true;
            }
        }
        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
            let lc = c.to_ascii_lowercase();
            let opt_idx = QUESTION_KEYS
                .iter()
                .position(|&k| k == lc)
                .or_else(|| ('1'..='9').position(|d| d == lc));
            if let Some(i) = opt_idx
                && i < q.options.len()
            {
                ui.sel = i;
                if q.multi_select {
                    ui.checked[i] = !ui.checked[i];
                } else {
                    return commit_question_answer(req, ui, q.options[i].label.clone());
                }
            }
        }
        _ => {}
    }
    QuestionAction::None
}

impl ChannelApp {
    /// Updates the channel's permission policy immediately: notifies all
    /// already-running turns via `live_policy`, auto-approves any queued
    /// permission cards that now pass `evaluate_permission`, and persists.
    pub(super) fn apply_permission_policy(&mut self, policy: PermissionPolicy) -> usize {
        self.state.permission_policy = policy;
        self.live_policy.set(policy);
        let cwd = self.state.effective_cwd();
        let mut kept = VecDeque::new();
        let mut auto_approved = 0usize;
        while let Some(req) = self.perm_queue.pop_front() {
            if matches!(
                runner::evaluate_permission(
                    req.can_write,
                    req.thread_root.is_some(),
                    policy,
                    &req.tool_name,
                    &req.input,
                    &cwd,
                    self.always_allowed
                        .covers(&req.member, &req.tool_name, &req.input, &cwd),
                ),
                runner::PermissionOutcome::Allow
            ) {
                let _ = req.reply.send(PermissionDecision::Allow);
                auto_approved += 1;
            } else {
                kept.push_back(req);
            }
        }
        self.perm_queue = kept;
        if auto_approved > 0 {
            self.perm_sel = 0;
            self.perm_scroll = 0;
            self.perm_expanded = false;
        }
        self.save();
        auto_approved
    }

    /// Warning when switching down from `yolo`/`yolo-all` while a running
    /// writer turn was already launched with CLI-level permission bypass.
    pub(super) fn bypass_downgrade_warning(&self, policy: PermissionPolicy) -> Option<String> {
        if matches!(policy, PermissionPolicy::Yolo | PermissionPolicy::YoloAll) {
            return None;
        }
        let active: Vec<String> = self
            .running
            .iter()
            .filter(|(_, r)| r.bypass_launched)
            .map(|(n, _)| format!("@{n}"))
            .collect();
        if active.is_empty() {
            None
        } else {
            Some(format!(
                "running {} still has yolo bypass until finished (Esc to stop)",
                active.join(", ")
            ))
        }
    }

    pub(super) fn resolve_permission(&mut self, decision: PermissionDecision) {
        self.perm_sel = 0;
        self.perm_scroll = 0;
        self.perm_expanded = false;
        if let Some(req) = self.perm_queue.pop_front() {
            if decision == PermissionDecision::Always && req.can_always {
                let cwd = self.state.effective_cwd();
                self.always_allowed
                    .allow(&req.member, &req.tool_name, &req.input, &cwd);
            }
            let label = match decision {
                PermissionDecision::Allow => "Allowed",
                PermissionDecision::Always => "Always allowed",
                PermissionDecision::Deny => "Denied",
            };
            let target = if req.summary.is_empty() {
                req.tool_name.clone()
            } else {
                format!(
                    "{}({})",
                    req.tool_name,
                    crate::util::quote(&req.summary, 40)
                )
            };
            let _ = req.reply.send(decision);
            self.say(format!("{label} @{}: {target}", req.member));
        }
    }

    pub(super) fn deny_all_permissions(&mut self) {
        self.perm_sel = 0;
        self.perm_scroll = 0;
        self.perm_expanded = false;
        while let Some(req) = self.perm_queue.pop_front() {
            let _ = req.reply.send(PermissionDecision::Deny);
        }
    }

    pub(super) fn resolve_question(&mut self, reply: QuestionReply) {
        self.question_ui.reset_all();
        if let Some(req) = self.question_queue.pop_front() {
            if let Some(h) = &req.handoff {
                let queued = apply_handoff_reply(&mut self.state, &mut self.pending, h, &reply);
                self.say(handoff_outcome_note(h, queued, None));
                if queued {
                    self.save();
                    self.pump_all_queues();
                }
                return;
            }
            let answered = matches!(reply, QuestionReply::Answers(_));
            let _ = req.reply.send(reply);
            if answered {
                self.say(format!("Answered @{}'s question", req.member));
            } else {
                self.say(format!("Dismissed @{}'s question", req.member));
            }
        }
    }

    pub(super) fn dismiss_all_questions(&mut self) {
        self.question_ui.reset_all();
        while let Some(req) = self.question_queue.pop_front() {
            let _ = req.reply.send(QuestionReply::Dismiss);
        }
    }

    /// Builds the scrollable body lines for the front permission request
    /// (header + command/args or collapsible inspect pill + wrapped reason),
    /// returning `(lines, optional inspect-pill row index)`.
    fn permission_body_lines(&self, width: u16) -> (Vec<Line<'static>>, Option<usize>) {
        let Some(req) = self.perm_queue.front() else {
            return (Vec::new(), None);
        };
        let color = member_color(&self.state, &req.member);
        let content_w = width.saturating_sub(2).max(1) as usize;
        let queued = self.perm_queue.len();
        let in_other_thread = req.thread_root.is_some() && req.thread_root != self.open_thread;

        let member_tag = if in_other_thread {
            format!("  (@{}, in thread)", req.member)
        } else {
            format!("  (@{})", req.member)
        };
        let ro_tag = if !req.can_write {
            if req.thread_root.is_some() {
                "  [read-only thread]"
            } else {
                "  [read-only agent]"
            }
        } else {
            ""
        };
        let pending_tag = if queued > 1 {
            format!("  +{} pending", queued - 1)
        } else {
            String::new()
        };
        let suffix_w = UnicodeWidthStr::width(member_tag.as_str())
            + UnicodeWidthStr::width(ro_tag)
            + UnicodeWidthStr::width(pending_tag.as_str());
        let call_str = if req.summary.is_empty() {
            req.tool_name.clone()
        } else {
            format!("{}({})", req.tool_name, req.summary)
        };
        let fits_one_line = !call_str.contains('\n')
            && UnicodeWidthStr::width(call_str.as_str()) + suffix_w <= content_w;

        let mut head_spans: Vec<Span<'static>> = vec![
            Span::styled(
                if fits_one_line {
                    call_str
                } else {
                    req.tool_name.clone()
                },
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(member_tag, Style::default().fg(color)),
        ];
        if !ro_tag.is_empty() {
            head_spans.push(Span::styled(ro_tag, Style::default().fg(Color::Yellow)));
        }
        if !pending_tag.is_empty() {
            head_spans.push(Span::styled(
                pending_tag,
                Style::default().fg(Color::DarkGray),
            ));
        }

        let mut body = vec![Line::from(head_spans)];
        let mut inspect_row = None;
        if !fits_one_line && !req.summary.is_empty() {
            let (cmd_lines, pill_off) = build_permission_command_lines(
                &req.summary,
                content_w,
                "  ",
                Style::default().fg(Color::White),
                self.perm_expanded,
            );
            if let Some(off) = pill_off {
                inspect_row = Some(body.len() + off);
            }
            body.extend(cmd_lines);
        }
        if !req.reason.is_empty() && req.reason != req.summary {
            body.extend(wrap_prompt_lines(
                &req.reason,
                content_w,
                "  ",
                Style::default().fg(Color::DarkGray),
            ));
        }
        (body, inspect_row)
    }

    /// Desired total height (including top rule and pinned choice lines) for
    /// the front inline permission card at `width`.
    pub(super) fn inline_permission_height(&self, width: u16) -> u16 {
        let Some(req) = self.perm_queue.front() else {
            return 0;
        };
        let body_h = self.permission_body_lines(width).0.len() as u16;
        let choices_h = if req.can_always { 4 } else { 3 }; // "Do you want to proceed?" + 2/3 choices
        1 + body_h + choices_h
    }

    /// Desired total height (including top rule, header, wrapped question and
    /// wrapped options) for the front inline question card at `width`.
    pub(super) fn inline_question_height(&self, width: u16) -> u16 {
        let Some(req) = self.question_queue.front() else {
            return 0;
        };
        let Some(q) = req.questions.get(self.question_ui.q_idx) else {
            return 0;
        };
        let content_w = width.saturating_sub(2).max(1) as usize;
        let q_lines = wrap_prompt_lines(&q.question, content_w, "", Style::default())
            .len()
            .max(1);
        let mut opt_lines = 0usize;
        for (i, opt) in q.options.iter().enumerate() {
            opt_lines += wrap_question_option(
                i,
                opt,
                q.multi_select.then_some(false),
                false,
                content_w,
                Color::White,
                "",
            )
            .len();
        }
        let other_lines = if self.question_ui.typing_other {
            wrap_text(
                &format!("❯ [o] Other: {}", self.question_ui.other_buf),
                content_w,
            )
            .len()
            .max(1)
        } else {
            1
        };
        // rule (1) + header (1) + question + options + other + optional submit
        (2 + q_lines + opt_lines + other_lines + usize::from(q.multi_select)) as u16
    }

    /// Renders the pending tool-permission prompt directly in place of the asking
    /// pane's input box (matching Claude Code / `agy`'s inline numbered selector
    /// with `❯`, `↑↓`, `Enter`, `1/2/3`, `y/a/n`, and click — never a modal).
    /// Long commands wrap cleanly and scroll while the choices stay pinned below.
    pub(super) fn draw_inline_permission(&mut self, f: &mut ratatui::Frame, area: Rect) {
        if area.height == 0 || area.width < 8 {
            return;
        }
        let Some(req) = self.perm_queue.front() else {
            return;
        };
        let color = member_color(&self.state, &req.member);
        let can_always = req.can_always;
        let (body, inspect_row) = self.permission_body_lines(area.width);

        let choices: Vec<(&'static str, PermissionDecision)> = if can_always {
            vec![
                ("[y] Yes", PermissionDecision::Allow),
                (
                    runner::always_label(&req.tool_name, &req.input),
                    PermissionDecision::Always,
                ),
                ("[n] No", PermissionDecision::Deny),
            ]
        } else {
            vec![
                ("[y] Yes", PermissionDecision::Allow),
                ("[n] No", PermissionDecision::Deny),
            ]
        };
        let sel = self.perm_sel.min(choices.len() - 1);
        self.perm_sel = sel;
        let mut action_rows: Vec<(Line<'static>, Option<PermissionDecision>)> = vec![(
            Line::from(Span::styled(
                "Do you want to proceed?",
                Style::default().fg(Color::Gray),
            )),
            None,
        )];
        for (i, &(label, dec)) in choices.iter().enumerate() {
            let active = i == sel;
            let line = if active {
                Line::from(vec![
                    Span::styled(
                        "❯ ",
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        label,
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                ])
            } else {
                Line::from(Span::styled(
                    format!("  {label}"),
                    Style::default().fg(Color::Gray),
                ))
            };
            action_rows.push((line, Some(dec)));
        }

        let avail = area.height.saturating_sub(1) as usize;
        let action_h = action_rows.len().min(avail);
        let body_avail = avail.saturating_sub(action_h);
        let max_scroll = body.len().saturating_sub(body_avail);
        self.perm_scroll = self.perm_scroll.min(max_scroll);
        let scroll = self.perm_scroll;

        let buf = f.buffer_mut();
        paint_prompt_rule(buf, area, color, scroll, body_avail, body.len());

        let mut y_off = 0usize;
        for (body_idx, line) in body.into_iter().enumerate().skip(scroll).take(body_avail) {
            let y = area.y + 1 + y_off as u16;
            let line_area = Rect::new(area.x + 1, y, area.width.saturating_sub(1), 1);
            Paragraph::new(line).render_into(line_area, buf);
            if inspect_row == Some(body_idx) {
                self.perm_inspect_hit = Some(Rect::new(area.x, y, area.width, 1));
            }
            y_off += 1;
        }
        for (line, dec) in action_rows.into_iter().take(action_h) {
            let y = area.y + 1 + y_off as u16;
            let line_area = Rect::new(area.x + 1, y, area.width.saturating_sub(1), 1);
            Paragraph::new(line).render_into(line_area, buf);
            if let Some(d) = dec {
                self.perm_hits
                    .push((Rect::new(area.x, y, area.width, 1), d));
            }
            y_off += 1;
        }
    }

    /// Renders an inline `AskUserQuestion` card in place of the asking pane's
    /// input box with home-row alpha keys (`[a]/[s]/[d]/[f]`), multi-select
    /// checkboxes, `[o] Other` free-text entry, full line wrapping, scrolling,
    /// and direct mouse click support.
    pub(super) fn draw_inline_question(&mut self, f: &mut ratatui::Frame, area: Rect) {
        if area.height == 0 || area.width < 8 {
            return;
        }
        let Some((member, thread_root, q_len, q_clone)) =
            self.question_queue.front().and_then(|r| {
                r.questions
                    .get(self.question_ui.q_idx)
                    .cloned()
                    .map(|q| (r.member.clone(), r.thread_root, r.questions.len(), q))
            })
        else {
            return;
        };
        self.question_ui.sync(&q_clone);
        let q_idx = self.question_ui.q_idx;
        let sel = self.question_ui.sel;
        let typing_other = self.question_ui.typing_other;
        let other_buf = self.question_ui.other_buf.clone();
        let checked = self.question_ui.checked.clone();

        let color = member_color(&self.state, &member);
        let content_w = area.width.saturating_sub(2).max(1) as usize;
        let queued = self.question_queue.len();
        let in_other_thread = thread_root.is_some() && thread_root != self.open_thread;

        let title_tag = if q_len > 1 {
            format!("Question {}/{q_len}", q_idx + 1)
        } else if !q_clone.header.is_empty() {
            q_clone.header.clone()
        } else {
            "Question".to_string()
        };
        let mut head_spans: Vec<Span<'static>> = vec![
            Span::styled(
                title_tag,
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if in_other_thread {
                    format!("  (@{member}, in thread)")
                } else {
                    format!("  (@{member})")
                },
                Style::default().fg(color),
            ),
        ];
        if q_clone.multi_select {
            head_spans.push(Span::styled(
                "  · multi-select",
                Style::default().fg(Color::DarkGray),
            ));
        }
        if queued > 1 {
            head_spans.push(Span::styled(
                format!("  +{} pending", queued - 1),
                Style::default().fg(Color::DarkGray),
            ));
        }
        let header_line = Line::from(head_spans);

        // Build all scrollable rows below the pinned header: wrapped question,
        // every wrapped option (no 6-item cap), Other input, and Submit bar.
        // Track the row span of the currently selected item for auto-scrolling.
        let mut rows: Vec<(Line<'static>, Option<QuestionHit>)> = Vec::new();
        for ql in wrap_prompt_lines(
            &q_clone.question,
            content_w,
            "",
            Style::default().fg(Color::White),
        ) {
            rows.push((ql, None));
        }

        let mut selected_span: Option<(usize, usize)> = None;
        for (i, opt) in q_clone.options.iter().enumerate() {
            let active = !typing_other && sel == i;
            let start = rows.len();
            let lines = wrap_question_option(
                i,
                opt,
                q_clone
                    .multi_select
                    .then(|| checked.get(i).copied().unwrap_or(false)),
                active,
                content_w,
                color,
                "",
            );
            for line in lines {
                rows.push((line, Some(QuestionHit::Option(i))));
            }
            if active {
                selected_span = Some((start, rows.len()));
            }
        }

        let other_start = rows.len();
        let other_active = typing_other || sel == q_clone.options.len();
        let mut other_cursor: Option<(usize, u16)> = None;
        if typing_other {
            let prefix = "❯ [o] Other: ";
            let wrapped = wrap_text(&format!("{prefix}{other_buf}"), content_w);
            for (li, seg) in wrapped.iter().enumerate() {
                if li == 0 {
                    let rest = seg.strip_prefix(prefix).unwrap_or(seg.as_str()).to_string();
                    rows.push((
                        Line::from(vec![
                            Span::styled(
                                prefix,
                                Style::default().fg(color).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(rest, Style::default().fg(Color::White)),
                        ]),
                        Some(QuestionHit::Other),
                    ));
                } else {
                    rows.push((
                        Line::from(Span::styled(seg.clone(), Style::default().fg(Color::White))),
                        Some(QuestionHit::Other),
                    ));
                }
            }
            if let Some(last) = wrapped.last() {
                other_cursor = Some((
                    other_start + wrapped.len() - 1,
                    UnicodeWidthStr::width(last.as_str()) as u16,
                ));
            }
        } else if other_active {
            rows.push((
                Line::from(Span::styled(
                    "❯ [o] Other (type custom answer)",
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )),
                Some(QuestionHit::Other),
            ));
        } else {
            rows.push((
                Line::from(Span::styled(
                    "  [o] Other (type custom answer)",
                    Style::default().fg(Color::DarkGray),
                )),
                Some(QuestionHit::Other),
            ));
        }
        if other_active {
            selected_span = Some((other_start, rows.len()));
        }

        if q_clone.multi_select {
            rows.push((
                Line::from(Span::styled(
                    "  [Enter] Submit selected",
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                )),
                Some(QuestionHit::Submit),
            ));
        }

        let avail_total = area.height.saturating_sub(1) as usize;
        if avail_total == 0 {
            return;
        }
        let body_avail = avail_total.saturating_sub(1);
        let max_scroll = rows.len().saturating_sub(body_avail);
        if !self.question_ui.manual_scroll
            && let Some((sel_start, sel_end)) = selected_span
            && body_avail > 0
        {
            if sel_start < self.question_ui.scroll {
                self.question_ui.scroll = sel_start;
            } else if sel_end > self.question_ui.scroll + body_avail {
                self.question_ui.scroll = sel_end.saturating_sub(body_avail);
            }
        }
        self.question_ui.scroll = self.question_ui.scroll.min(max_scroll);
        let scroll = self.question_ui.scroll;

        let buf = f.buffer_mut();
        paint_prompt_rule(buf, area, color, scroll, body_avail, rows.len());
        Paragraph::new(header_line).render_into(
            Rect::new(area.x + 1, area.y + 1, area.width.saturating_sub(1), 1),
            buf,
        );

        for (i, (line, hit)) in rows.into_iter().skip(scroll).take(body_avail).enumerate() {
            let y = area.y + 2 + i as u16;
            let line_area = Rect::new(area.x + 1, y, area.width.saturating_sub(1), 1);
            Paragraph::new(line).render_into(line_area, buf);
            if let Some(h) = hit {
                self.question_hits
                    .push((Rect::new(area.x, y, area.width, 1), h));
            }
        }
        if let Some((row_idx, col_w)) = other_cursor
            && row_idx >= scroll
            && row_idx - scroll < body_avail
        {
            let cy = area.y + 2 + (row_idx - scroll) as u16;
            let cx = (area.x + 1 + col_w).min(area.right().saturating_sub(1));
            f.set_cursor_position(Position::new(cx, cy));
        }
    }
}
