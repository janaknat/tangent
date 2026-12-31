//! Background-channel prompts surfaced as the HUD toast and modal.

use super::*;

impl ChannelApp {
    pub(super) fn push_dispatch(
        &mut self,
        channel_id: String,
        channel_name: String,
        kind: DispatchKind,
    ) {
        let id = self.next_dispatch_id;
        self.next_dispatch_id += 1;
        self.dispatches.push_back(DispatchItem {
            id,
            channel_id,
            channel_name,
            kind,
            snoozed: false,
        });
    }

    pub(super) fn on_key_dispatch(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
            self.request_ctrl_q();
            return;
        }
        if self.keys.is_tangerine(k) {
            self.close_dispatch_modal();
            return;
        }
        let Some(idx) = self.active_dispatch_index() else {
            self.close_dispatch_modal();
            return;
        };
        let is_perm = self.dispatches[idx].is_permission();
        let is_question = self.dispatches[idx].is_question();
        let can_always = self.dispatches[idx].can_always();
        let dispatch_id = self.dispatches[idx].id;
        let target_cid = self.dispatches[idx].channel_id.clone();

        if is_question {
            if self.dispatch_question_id != Some(dispatch_id) {
                self.dispatch_question_id = Some(dispatch_id);
                self.dispatch_question_ui.reset_all();
            }
            let action = if let Some(req) = self.dispatches[idx].question() {
                handle_question_key(req, &mut self.dispatch_question_ui, k, true)
            } else {
                QuestionAction::None
            };
            match action {
                QuestionAction::None => {}
                QuestionAction::Finished(reply) => {
                    self.resolve_dispatch_question(dispatch_id, reply);
                }
                QuestionAction::Jump => {
                    self.close_dispatch_modal();
                    self.switch_channel(&target_cid);
                }
                QuestionAction::Snooze => {
                    self.snooze_dispatch(dispatch_id);
                }
            }
            return;
        }

        // Ignore Ctrl/Alt chords (e.g. Ctrl-A) so they never accidentally
        // trigger single-key permission decisions in the HUD modal.
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }

        match k.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Char('1') if is_perm => {
                self.resolve_dispatch_decision(dispatch_id, PermissionDecision::Allow);
            }
            KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Char('2')
                if is_perm && can_always =>
            {
                self.resolve_dispatch_decision(dispatch_id, PermissionDecision::Always);
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('3') if is_perm => {
                self.resolve_dispatch_decision(dispatch_id, PermissionDecision::Deny);
            }
            KeyCode::Char('2') if is_perm && !can_always => {
                self.resolve_dispatch_decision(dispatch_id, PermissionDecision::Deny);
            }
            KeyCode::Char('d') | KeyCode::Char('D') if !is_perm => {
                self.dismiss_dispatch(dispatch_id);
            }
            KeyCode::Char('j') | KeyCode::Char('J') => {
                self.close_dispatch_modal();
                self.switch_channel(&target_cid);
            }
            KeyCode::Char('l') | KeyCode::Char('L') | KeyCode::Esc => {
                self.snooze_dispatch(dispatch_id);
            }
            KeyCode::PageUp => {
                self.dispatch_scroll = self.dispatch_scroll.saturating_sub(4);
            }
            KeyCode::PageDown => {
                self.dispatch_scroll = self.dispatch_scroll.saturating_add(4);
            }
            KeyCode::Char('i') | KeyCode::Char('I') if is_perm => {
                self.dispatch_perm_expanded = !self.dispatch_perm_expanded;
                self.dispatch_scroll = 0;
            }
            KeyCode::Enter => {
                if is_perm {
                    self.resolve_dispatch_decision(dispatch_id, PermissionDecision::Allow);
                } else {
                    self.close_dispatch_modal();
                    self.switch_channel(&target_cid);
                }
            }
            _ => {}
        }
    }

    pub(super) fn active_dispatch_index(&self) -> Option<usize> {
        self.dispatches
            .iter()
            .position(|d| !d.snoozed)
            .or_else(|| (!self.dispatches.is_empty()).then_some(0))
    }

    pub(super) fn open_dispatch_modal(&mut self) {
        if self.dispatches.is_empty() {
            return self.say("No pending background dispatches");
        }
        for d in &mut self.dispatches {
            d.snoozed = false;
        }
        if self.focus != Focus::Dispatch {
            self.dispatch_prev_focus = self.focus;
        }
        self.dispatch_scroll = 0;
        self.dispatch_perm_expanded = false;
        self.focus = Focus::Dispatch;
    }

    pub(super) fn close_dispatch_modal(&mut self) {
        if self.focus == Focus::Dispatch {
            self.focus = match self.dispatch_prev_focus {
                Focus::Dispatch => Focus::Main,
                Focus::Thread if self.open_thread.is_none() => Focus::Main,
                other => other,
            };
        }
    }

    pub(super) fn resolve_dispatch_decision(&mut self, dispatch_id: u64, dec: PermissionDecision) {
        self.dispatch_scroll = 0;
        self.dispatch_perm_expanded = false;
        if let Some(pos) = self.dispatches.iter().position(|d| d.id == dispatch_id) {
            let item = self.dispatches.remove(pos).unwrap();
            let label = match dec {
                PermissionDecision::Allow => "Allowed",
                PermissionDecision::Always => "Always allowed",
                PermissionDecision::Deny => "Denied",
            };
            if let DispatchKind::Permission(req) = item.kind {
                if dec == PermissionDecision::Always && req.can_always {
                    if item.channel_id == self.state.id {
                        self.always_allowed_tools
                            .entry(req.member.clone())
                            .or_default()
                            .insert(req.tool_name.clone());
                    } else if let Some(slot) = self.bg_channels.get_mut(&item.channel_id) {
                        slot.always_allowed_tools
                            .entry(req.member.clone())
                            .or_default()
                            .insert(req.tool_name.clone());
                    }
                }
                let _ = req.reply.send(dec);
                self.say(format!(
                    "{label} {} for @{} in #{}",
                    req.tool_name, req.member, item.channel_name
                ));
            }
        }
        if self.dispatches.iter().all(|d| d.snoozed) {
            self.close_dispatch_modal();
        }
    }

    pub(super) fn resolve_dispatch_question(&mut self, dispatch_id: u64, reply: QuestionReply) {
        if self.dispatch_question_id == Some(dispatch_id) {
            self.dispatch_question_id = None;
            self.dispatch_question_ui.reset_all();
        }
        if let Some(pos) = self.dispatches.iter().position(|d| d.id == dispatch_id) {
            let item = self.dispatches.remove(pos).unwrap();
            let answered = matches!(reply, QuestionReply::Answers(_));
            if let DispatchKind::Question(req) = item.kind {
                if let Some(h) = &req.handoff {
                    let queued = if item.channel_id == self.state.id {
                        let q = apply_handoff_reply(&mut self.state, &mut self.pending, h, &reply);
                        if q {
                            self.save();
                        }
                        q
                    } else if let Some(slot) = self.bg_channels.get_mut(&item.channel_id) {
                        let q = apply_handoff_reply(&mut slot.state, &mut slot.pending, h, &reply);
                        let snapshot = q.then(|| slot.state.clone());
                        if let Some(st) = snapshot {
                            self.save_channel_state(&st);
                        }
                        q
                    } else {
                        false
                    };
                    self.say(handoff_outcome_note(h, queued, Some(&item.channel_name)));
                    if queued {
                        self.pump_all_queues();
                    }
                } else {
                    let _ = req.reply.send(reply);
                    let verb = if answered { "Answered" } else { "Dismissed" };
                    self.say(format!(
                        "{verb} @{}'s question in #{}",
                        req.member, item.channel_name
                    ));
                }
            }
        }
        if self.dispatches.iter().all(|d| d.snoozed) {
            self.close_dispatch_modal();
        }
    }

    pub(super) fn snooze_dispatch(&mut self, dispatch_id: u64) {
        self.dispatch_scroll = 0;
        self.dispatch_perm_expanded = false;
        if let Some(item) = self.dispatches.iter_mut().find(|d| d.id == dispatch_id) {
            item.snoozed = true;
            let name = item.channel_name.clone();
            let key = self.keys.tangerine_hint.clone();
            self.say(format!(
                "Snoozed #{name} dispatch ({key} to attend · C-\\ j to jump)"
            ));
        }
        if self.dispatches.iter().all(|d| d.snoozed) {
            self.close_dispatch_modal();
        }
    }

    pub(super) fn dismiss_dispatch(&mut self, dispatch_id: u64) {
        self.dispatch_scroll = 0;
        self.dispatch_perm_expanded = false;
        if let Some(pos) = self.dispatches.iter().position(|d| d.id == dispatch_id) {
            self.dispatches.remove(pos);
        }
        if self.dispatches.iter().all(|d| d.snoozed) {
            self.close_dispatch_modal();
        }
    }

    pub(super) fn toggle_dnd(&mut self) {
        self.dnd = !self.dnd;
        self.save_workspace();
        let key = self.keys.tangerine_hint.clone();
        self.say(if self.dnd {
            format!("Do Not Disturb ON — Tangerine HUD popups muted ({key} still attends)")
        } else {
            "Do Not Disturb OFF — Tangerine HUD popups active".to_string()
        });
    }

    pub(super) fn channel_has_blocker(&self, cid: &str) -> bool {
        if cid == self.state.id && (!self.perm_queue.is_empty() || !self.question_queue.is_empty())
        {
            return true;
        }
        if self
            .bg_channels
            .get(cid)
            .is_some_and(|s| !s.perm_queue.is_empty() || !s.question_queue.is_empty())
        {
            return true;
        }
        self.dispatches.iter().any(|d| d.channel_id == cid)
    }

    /// Stage 1 — Non-blocking peripheral Tangerine HUD toast (top-right).
    /// Never steals keyboard focus; click `[Yes]/[No]/[Jump]` or press `C-\ a`.
    pub(super) fn draw_dispatch_toast(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let Some(idx) = self.dispatches.iter().position(|d| !d.snoozed) else {
            return;
        };
        if area.width < 32 || area.height < 6 {
            return;
        }
        let d = &self.dispatches[idx];
        let total = self.dispatches.iter().filter(|x| !x.snoozed).count();
        let did = d.id;
        let is_perm = d.is_permission();
        let ro_tag = if d.is_read_only_permission() {
            " (read-only)"
        } else {
            ""
        };
        let title = format!(
            " ✦ #{} · @{}{ro_tag} {} ({}/{}) ",
            d.channel_name,
            d.member(),
            d.label(),
            1,
            total
        );
        let headline = d.headline();

        let w = 56u16.min(area.width.saturating_sub(2));
        let h = 4u16;
        let x = area.right().saturating_sub(w + 1);
        let y = area.y + 1;
        let rect = Rect::new(x, y, w, h);
        let inner_w = w.saturating_sub(2) as usize;

        let line0 = Line::from(Span::styled(
            format!(
                " {}",
                crate::util::quote(&headline, inner_w.saturating_sub(1))
            ),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ));
        let focus_hint = format!(" [{}] ", self.keys.tangerine_hint);
        let mut bx = x + 1 + UnicodeWidthStr::width(focus_hint.as_str()) as u16;
        let mut act_spans = vec![Span::styled(
            focus_hint,
            Style::default().fg(TANGERINE_COLOR),
        )];
        let btn_y = y + 2;
        let is_question = d.is_question();
        let btns: Vec<(&str, Color, DispatchClick)> = if is_perm {
            vec![
                (
                    " Yes ",
                    Color::Green,
                    DispatchClick::Decision(PermissionDecision::Allow),
                ),
                (
                    " No ",
                    Color::Red,
                    DispatchClick::Decision(PermissionDecision::Deny),
                ),
                (" Jump ", Color::Cyan, DispatchClick::Jump),
            ]
        } else if is_question {
            vec![
                (" Answer ", Color::Green, DispatchClick::FocusModal),
                (" Jump ", Color::Cyan, DispatchClick::Jump),
                (" Later ", Color::Gray, DispatchClick::Snooze),
            ]
        } else {
            vec![
                (" Jump ", Color::Cyan, DispatchClick::Jump),
                (" Dismiss ", Color::Gray, DispatchClick::Dismiss),
            ]
        };
        for (lbl, bg, act) in btns {
            let bw = lbl.len() as u16;
            if bx + bw < rect.right() {
                let brect = Rect::new(bx, btn_y, bw, 1);
                self.dispatch_hits.push((brect, did, act));
                act_spans.push(Span::styled(
                    lbl,
                    Style::default()
                        .fg(Color::Black)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
                act_spans.push(Span::raw(" "));
                bx += bw + 1;
            }
        }
        // Clicking the header line of the toast focuses the full modal.
        self.dispatch_hits
            .push((Rect::new(x, y, w, 2), did, DispatchClick::FocusModal));

        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(vec![line0, Line::from(act_spans)]).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(TANGERINE_COLOR))
                    .title(Span::styled(
                        truncate_chars(&title, w.saturating_sub(2) as usize),
                        Style::default()
                            .fg(TANGERINE_COLOR)
                            .add_modifier(Modifier::BOLD),
                    )),
            ),
            rect,
        );
    }

    /// Stage 2 — Focused Tangerine HUD modal (`Focus::Dispatch`) with home-row
    /// alpha keys (`[y] Yes`, `[a] Always`, `[n] No`, `[j] Jump`, `[l] Later`,
    /// or `[a]/[s]/[d]/[f]` + `[o] Other` for background `AskUserQuestion` cards).
    pub(super) fn draw_dispatch_modal(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let Some(idx) = self.active_dispatch_index() else {
            return;
        };
        let d = &self.dispatches[idx];
        let did = d.id;
        let is_perm = d.is_permission();
        let is_question = d.is_question();
        let can_always = d.can_always();
        let total = self.dispatches.len();
        let ro_tag = if d.is_read_only_permission() {
            " (read-only)"
        } else {
            ""
        };
        let title = format!(
            " ✦ Tangerine HUD · #{} · @{}{ro_tag} {} ({}/{}) ",
            d.channel_name,
            d.member(),
            d.label(),
            idx + 1,
            total
        );

        if is_question {
            if self.dispatch_question_id != Some(did) {
                self.dispatch_question_id = Some(did);
                self.dispatch_question_ui.reset_all();
            }
            let Some((q_len, q_clone)) = self.dispatches[idx].question().and_then(|req| {
                req.questions
                    .get(self.dispatch_question_ui.q_idx)
                    .cloned()
                    .map(|q| (req.questions.len(), q))
            }) else {
                return;
            };
            self.dispatch_question_ui.sync(&q_clone);
            let q_idx = self.dispatch_question_ui.q_idx;
            let sel = self.dispatch_question_ui.sel;
            let typing_other = self.dispatch_question_ui.typing_other;
            let other_buf = self.dispatch_question_ui.other_buf.clone();
            let checked = self.dispatch_question_ui.checked.clone();

            let w = 78u16.min(area.width.saturating_sub(2)).max(32);
            let inner_w = w.saturating_sub(3) as usize;
            let mut rows: Vec<(Line<'static>, Option<DispatchClick>)> = Vec::new();
            let q_prefix = if q_len > 1 {
                format!("Q{}/{q_len}: ", q_idx + 1)
            } else if !q_clone.header.is_empty() {
                format!("{}: ", q_clone.header)
            } else {
                String::new()
            };
            for ql in wrap_prompt_lines(
                &format!("{q_prefix}{}", q_clone.question),
                inner_w,
                " ",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ) {
                rows.push((ql, None));
            }

            let mut selected_span: Option<(usize, usize)> = None;
            for (i, opt) in q_clone.options.iter().enumerate() {
                let active = !typing_other && sel == i;
                let start = rows.len();
                for line in wrap_question_option(
                    i,
                    opt,
                    q_clone
                        .multi_select
                        .then(|| checked.get(i).copied().unwrap_or(false)),
                    active,
                    inner_w,
                    TANGERINE_COLOR,
                    " ",
                ) {
                    rows.push((line, Some(DispatchClick::AnswerOption(i))));
                }
                if active {
                    selected_span = Some((start, rows.len()));
                }
            }

            let other_start = rows.len();
            let other_active = typing_other || sel == q_clone.options.len();
            let mut other_cursor: Option<(usize, u16)> = None;
            if typing_other {
                let prefix = " ❯ [o] Other: ";
                let wrapped = wrap_text(&format!("{prefix}{other_buf}"), inner_w);
                for (li, seg) in wrapped.iter().enumerate() {
                    if li == 0 {
                        let rest = seg.strip_prefix(prefix).unwrap_or(seg.as_str()).to_string();
                        rows.push((
                            Line::from(vec![
                                Span::styled(
                                    prefix,
                                    Style::default()
                                        .fg(TANGERINE_COLOR)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(rest, Style::default().fg(Color::White)),
                            ]),
                            Some(DispatchClick::AnswerOther),
                        ));
                    } else {
                        rows.push((
                            Line::from(Span::styled(
                                format!(" {seg}"),
                                Style::default().fg(Color::White),
                            )),
                            Some(DispatchClick::AnswerOther),
                        ));
                    }
                }
                if let Some(last) = wrapped.last() {
                    let extra = if wrapped.len() > 1 { 1 } else { 0 };
                    other_cursor = Some((
                        other_start + wrapped.len() - 1,
                        (UnicodeWidthStr::width(last.as_str()) + extra) as u16,
                    ));
                }
            } else if other_active {
                rows.push((
                    Line::from(Span::styled(
                        " ❯ [o] Other (type custom answer)",
                        Style::default()
                            .fg(TANGERINE_COLOR)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Some(DispatchClick::AnswerOther),
                ));
            } else {
                rows.push((
                    Line::from(Span::styled(
                        "   [o] Other (type custom answer)",
                        Style::default().fg(Color::DarkGray),
                    )),
                    Some(DispatchClick::AnswerOther),
                ));
            }
            if other_active {
                selected_span = Some((other_start, rows.len()));
            }

            let max_h = area.height.saturating_sub(2).max(6).min(area.height);
            let h = (rows.len() as u16 + 4).min(max_h);
            let body_avail = h.saturating_sub(4) as usize;
            let max_scroll = rows.len().saturating_sub(body_avail);
            if !self.dispatch_question_ui.manual_scroll
                && let Some((sel_start, sel_end)) = selected_span
                && body_avail > 0
            {
                if sel_start < self.dispatch_question_ui.scroll {
                    self.dispatch_question_ui.scroll = sel_start;
                } else if sel_end > self.dispatch_question_ui.scroll + body_avail {
                    self.dispatch_question_ui.scroll = sel_end.saturating_sub(body_avail);
                }
            }
            self.dispatch_question_ui.scroll = self.dispatch_question_ui.scroll.min(max_scroll);
            let scroll = self.dispatch_question_ui.scroll;
            let total_rows = rows.len();

            let rx = area.x + area.width.saturating_sub(w) / 2;
            let ry = area.y + area.height.saturating_sub(h) / 3;
            let rect = Rect::new(rx, ry, w, h);

            let mut rendered_lines: Vec<Line<'static>> = Vec::with_capacity(body_avail + 2);
            for (row_i, (line, hit)) in rows.into_iter().skip(scroll).take(body_avail).enumerate() {
                if let Some(act) = hit {
                    let y = ry + 1 + row_i as u16;
                    if y < rect.bottom().saturating_sub(1) {
                        self.dispatch_hits.push((
                            Rect::new(rx + 1, y, w.saturating_sub(2), 1),
                            did,
                            act,
                        ));
                    }
                }
                rendered_lines.push(line);
            }
            rendered_lines.push(Line::from(""));

            let btn_y = ry + 1 + rendered_lines.len() as u16;
            let mut bx = rx + 2;
            let mut action_spans = vec![Span::raw(" ")];
            let mut actions: Vec<(&str, Color, DispatchClick)> = Vec::new();
            if q_clone.multi_select {
                actions.push((
                    " [Enter] Submit ",
                    Color::Green,
                    DispatchClick::AnswerSubmit,
                ));
            }
            actions.push((" [j] Jump ", TANGERINE_COLOR, DispatchClick::Jump));
            actions.push((" [l] Later ", Color::Gray, DispatchClick::Snooze));
            for (lbl, bg, act) in actions {
                let bw = lbl.len() as u16;
                if bx + bw < rect.right() && btn_y < rect.bottom().saturating_sub(1) {
                    self.dispatch_hits
                        .push((Rect::new(bx, btn_y, bw, 1), did, act));
                    action_spans.push(Span::styled(
                        lbl,
                        Style::default()
                            .fg(Color::Black)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                    action_spans.push(Span::raw(" "));
                    bx += bw + 1;
                }
            }
            rendered_lines.push(Line::from(action_spans));

            let mut block = Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(TANGERINE_COLOR))
                .title(Span::styled(
                    truncate_chars(&title, w.saturating_sub(2) as usize),
                    Style::default()
                        .fg(TANGERINE_COLOR)
                        .add_modifier(Modifier::BOLD),
                ));
            if total_rows > body_avail && body_avail > 0 {
                let first = scroll + 1;
                let last = (scroll + body_avail).min(total_rows);
                block = block.title_bottom(Span::styled(
                    format!(" ↑↓ PgUp/PgDn or scroll ({first}-{last}/{total_rows}) "),
                    Style::default().fg(Color::Yellow),
                ));
            }

            f.render_widget(Clear, rect);
            f.render_widget(Paragraph::new(rendered_lines).block(block), rect);
            if let Some((row_idx, col_w)) = other_cursor
                && row_idx >= scroll
                && row_idx - scroll < body_avail
            {
                let cy = ry + 1 + (row_idx - scroll) as u16;
                let cx = (rx + 1 + col_w).min(rect.right().saturating_sub(2));
                if cy < rect.bottom().saturating_sub(1) {
                    f.set_cursor_position(Position::new(cx, cy));
                }
            }
            return;
        }

        let headline = d.headline();
        let reason = d.reason().to_string();

        let w = 76u16.min(area.width.saturating_sub(2)).max(28);
        let inner_w = w.saturating_sub(3) as usize;
        let head_style = Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD);
        let (mut body, inspect_row) = if is_perm {
            build_permission_command_lines(
                &headline,
                inner_w,
                " ",
                head_style,
                self.dispatch_perm_expanded,
            )
        } else {
            (wrap_prompt_lines(&headline, inner_w, " ", head_style), None)
        };
        if !reason.is_empty() && reason != headline {
            body.extend(wrap_prompt_lines(
                &reason,
                inner_w,
                " ",
                Style::default().fg(Color::Gray),
            ));
        }

        let max_h = area.height.saturating_sub(2).max(6).min(area.height);
        let h = (body.len() as u16 + 4).min(max_h);
        let body_avail = h.saturating_sub(4) as usize;
        let max_scroll = body.len().saturating_sub(body_avail);
        self.dispatch_scroll = self.dispatch_scroll.min(max_scroll);
        let scroll = self.dispatch_scroll;
        let total_rows = body.len();

        let rx = area.x + area.width.saturating_sub(w) / 2;
        let ry = area.y + area.height.saturating_sub(h) / 3;
        let rect = Rect::new(rx, ry, w, h);

        let mut lines: Vec<Line<'static>> = Vec::with_capacity(body_avail + 2);
        for (row_i, (body_idx, line)) in body
            .into_iter()
            .enumerate()
            .skip(scroll)
            .take(body_avail)
            .enumerate()
        {
            if inspect_row == Some(body_idx) {
                let y = ry + 1 + row_i as u16;
                if y < rect.bottom().saturating_sub(1) {
                    self.dispatch_hits.push((
                        Rect::new(rx + 1, y, w.saturating_sub(2), 1),
                        did,
                        DispatchClick::ToggleInspect,
                    ));
                }
            }
            lines.push(line);
        }
        lines.push(Line::from(""));

        let btn_y = ry + 1 + lines.len() as u16;
        let mut bx = rx + 2;
        let mut action_spans = vec![Span::raw(" ")];
        let actions: Vec<(&str, Color, DispatchClick)> = if is_perm {
            let mut v = vec![(
                " [y] Yes ",
                Color::Green,
                DispatchClick::Decision(PermissionDecision::Allow),
            )];
            if can_always {
                v.push((
                    " [a] Always ",
                    Color::Cyan,
                    DispatchClick::Decision(PermissionDecision::Always),
                ));
            }
            v.push((
                " [n] No ",
                Color::Red,
                DispatchClick::Decision(PermissionDecision::Deny),
            ));
            v.push((" [j] Jump ", TANGERINE_COLOR, DispatchClick::Jump));
            v.push((" [l] Later ", Color::Gray, DispatchClick::Snooze));
            v
        } else {
            vec![
                (" [j] Jump ", TANGERINE_COLOR, DispatchClick::Jump),
                (" [d] Dismiss ", Color::Gray, DispatchClick::Dismiss),
                (" [l] Later ", Color::DarkGray, DispatchClick::Snooze),
            ]
        };
        for (lbl, bg, act) in actions {
            let bw = lbl.len() as u16;
            if bx + bw < rect.right() && btn_y < rect.bottom().saturating_sub(1) {
                self.dispatch_hits
                    .push((Rect::new(bx, btn_y, bw, 1), did, act));
                action_spans.push(Span::styled(
                    lbl,
                    Style::default()
                        .fg(Color::Black)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
                action_spans.push(Span::raw(" "));
                bx += bw + 1;
            }
        }
        lines.push(Line::from(action_spans));

        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(TANGERINE_COLOR))
            .title(Span::styled(
                truncate_chars(&title, w.saturating_sub(2) as usize),
                Style::default()
                    .fg(TANGERINE_COLOR)
                    .add_modifier(Modifier::BOLD),
            ));
        if total_rows > body_avail && body_avail > 0 {
            let first = scroll + 1;
            let last = (scroll + body_avail).min(total_rows);
            block = block.title_bottom(Span::styled(
                format!(" ↑↓ PgUp/PgDn or scroll ({first}-{last}/{total_rows}) "),
                Style::default().fg(Color::Yellow),
            ));
        }

        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(lines).block(block), rect);
    }
}
