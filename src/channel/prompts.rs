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
    }

    pub(super) fn reset_all(&mut self) {
        *self = Self::default();
    }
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
            KeyCode::Backspace => {
                ui.other_buf.pop();
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                ui.other_buf.clear();
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                ui.other_buf.push(c);
            }
            _ => {}
        }
        return QuestionAction::None;
    }

    let n_rows = q.options.len() + 1;
    match k.code {
        KeyCode::Up | KeyCode::Char('k') => {
            ui.sel = (ui.sel + n_rows - 1) % n_rows;
        }
        KeyCode::Down => {
            ui.sel = (ui.sel + 1) % n_rows;
        }
        KeyCode::Char('j') | KeyCode::Char('J') => {
            if allow_hud_keys {
                return QuestionAction::Jump;
            }
            ui.sel = (ui.sel + 1) % n_rows;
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
    pub(super) fn resolve_permission(&mut self, decision: PermissionDecision) {
        self.perm_sel = 0;
        if let Some(req) = self.perm_queue.pop_front() {
            if decision == PermissionDecision::Always {
                self.always_allowed_tools.insert(req.tool_name.clone());
            }
            let label = match decision {
                PermissionDecision::Allow => "Allowed",
                PermissionDecision::Always => "Always allowed",
                PermissionDecision::Deny => "Denied",
            };
            let target = if req.summary.is_empty() {
                req.tool_name.clone()
            } else {
                format!("{}({})", req.tool_name, truncate_chars(&req.summary, 40))
            };
            let _ = req.reply.send(decision);
            self.say(format!("{label} @{}: {target}", req.member));
        }
    }

    pub(super) fn deny_all_permissions(&mut self) {
        self.perm_sel = 0;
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

    /// Renders the pending tool-permission prompt directly in place of the asking
    /// pane's input box (matching Claude Code / `agy`'s inline numbered selector
    /// with `❯`, `↑↓`, `Enter`, `1/2/3`, `y/a/n`, and click — never a modal).
    pub(super) fn draw_inline_permission(&mut self, f: &mut ratatui::Frame, area: Rect) {
        if area.height == 0 || area.width < 8 {
            return;
        }
        let Some(req) = self.perm_queue.front() else {
            return;
        };
        let color = member_color(&self.state, &req.member);
        let content_w = area.width.saturating_sub(2).max(1) as usize;
        let queued = self.perm_queue.len();
        let in_other_thread = req.thread_root.is_some() && req.thread_root != self.open_thread;

        let buf = f.buffer_mut();
        // Top rule replacing the normal input divider.
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(area.width as usize),
            Style::default().fg(color),
        )))
        .render_into(Rect::new(area.x, area.y, area.width, 1), buf);

        let call_str = if req.summary.is_empty() {
            req.tool_name.clone()
        } else {
            format!("{}({})", req.tool_name, req.summary)
        };
        let mut head_spans: Vec<Span<'static>> = vec![
            Span::styled(
                truncate_chars(&call_str, content_w.saturating_sub(18).max(12)),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if in_other_thread {
                    format!("  (@{}, in thread)", req.member)
                } else {
                    format!("  (@{})", req.member)
                },
                Style::default().fg(color),
            ),
        ];
        if queued > 1 {
            head_spans.push(Span::styled(
                format!("  +{} pending", queued - 1),
                Style::default().fg(Color::DarkGray),
            ));
        }

        let mut rows: Vec<(Line<'static>, Option<PermissionDecision>)> =
            vec![(Line::from(head_spans), None)];
        if !req.reason.is_empty() && req.reason != req.summary {
            rows.push((
                Line::from(Span::styled(
                    format!(
                        "  {}",
                        truncate_chars(&req.reason, content_w.saturating_sub(2))
                    ),
                    Style::default().fg(Color::DarkGray),
                )),
                None,
            ));
        }
        rows.push((
            Line::from(Span::styled(
                "Do you want to proceed?",
                Style::default().fg(Color::Gray),
            )),
            None,
        ));

        let choices: Vec<(&'static str, PermissionDecision)> = if req.can_always {
            vec![
                ("[y] Yes", PermissionDecision::Allow),
                ("[a] Always allow for this tool", PermissionDecision::Always),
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
            rows.push((line, Some(dec)));
        }

        let avail = area.height.saturating_sub(1) as usize;
        for (i, (line, dec)) in rows.into_iter().take(avail).enumerate() {
            let y = area.y + 1 + i as u16;
            let line_area = Rect::new(area.x + 1, y, area.width.saturating_sub(1), 1);
            Paragraph::new(line).render_into(line_area, buf);
            if let Some(d) = dec {
                self.perm_hits
                    .push((Rect::new(area.x, y, area.width, 1), d));
            }
        }
    }

    /// Renders an inline `AskUserQuestion` card in place of the asking pane's
    /// input box with home-row alpha keys (`[a]/[s]/[d]/[f]`), multi-select
    /// checkboxes, `[o] Other` free-text entry, and direct mouse click support.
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

        let buf = f.buffer_mut();
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(area.width as usize),
            Style::default().fg(color),
        )))
        .render_into(Rect::new(area.x, area.y, area.width, 1), buf);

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

        let mut rows: Vec<(Line<'static>, Option<QuestionHit>)> = vec![
            (Line::from(head_spans), None),
            (
                Line::from(Span::styled(
                    truncate_chars(&q_clone.question, content_w),
                    Style::default().fg(Color::White),
                )),
                None,
            ),
        ];

        for (i, opt) in q_clone.options.iter().take(6).enumerate() {
            let key = QUESTION_KEYS.get(i).copied().unwrap_or(' ');
            let active = !typing_other && sel == i;
            let check = if q_clone.multi_select {
                if checked.get(i).copied().unwrap_or(false) {
                    "[x] "
                } else {
                    "[ ] "
                }
            } else {
                ""
            };
            let desc = if opt.description.is_empty() {
                String::new()
            } else {
                format!(" — {}", opt.description)
            };
            let body = truncate_chars(
                &format!("[{key}] {check}{}{desc}", opt.label),
                content_w.saturating_sub(2),
            );
            let line = if active {
                Line::from(vec![
                    Span::styled(
                        "❯ ",
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        body,
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                ])
            } else {
                Line::from(Span::styled(
                    format!("  {body}"),
                    Style::default().fg(Color::Gray),
                ))
            };
            rows.push((line, Some(QuestionHit::Option(i))));
        }

        let other_row_idx = rows.len();
        let other_active = typing_other || sel == q_clone.options.len();
        let other_line = if typing_other {
            let shown = truncate_chars(&other_buf, content_w.saturating_sub(14));
            Line::from(vec![
                Span::styled(
                    "❯ [o] Other: ",
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(shown, Style::default().fg(Color::White)),
            ])
        } else if other_active {
            Line::from(Span::styled(
                "❯ [o] Other (type custom answer)",
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ))
        } else {
            Line::from(Span::styled(
                "  [o] Other (type custom answer)",
                Style::default().fg(Color::DarkGray),
            ))
        };
        rows.push((other_line, Some(QuestionHit::Other)));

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

        let avail = area.height.saturating_sub(1) as usize;
        for (i, (line, hit)) in rows.into_iter().take(avail).enumerate() {
            let y = area.y + 1 + i as u16;
            let line_area = Rect::new(area.x + 1, y, area.width.saturating_sub(1), 1);
            Paragraph::new(line).render_into(line_area, buf);
            if let Some(h) = hit {
                self.question_hits
                    .push((Rect::new(area.x, y, area.width, 1), h));
            }
        }
        if typing_other && other_row_idx < avail {
            let cy = area.y + 1 + other_row_idx as u16;
            let cx = (area.x + 1 + 13 + UnicodeWidthStr::width(other_buf.as_str()) as u16)
                .min(area.right().saturating_sub(1));
            f.set_cursor_position(Position::new(cx, cy));
        }
    }
}
