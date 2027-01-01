//! Mouse handling.

use super::*;

impl ChannelApp {
    pub(super) fn on_mouse(&mut self, m: MouseEvent) {
        if self.leave_prompt.is_some() || self.away_summary.is_some() {
            return;
        }
        let pos = Position::new(m.column, m.row);
        self.hover = Some(pos);
        if self.help {
            match m.kind {
                MouseEventKind::ScrollUp => self.scroll_help(-3),
                MouseEventKind::ScrollDown => self.scroll_help(3),
                MouseEventKind::Down(MouseButton::Left) => self.close_help(),
                _ => {}
            }
            return;
        }
        if self.mode_picker.is_some() {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                if let Some((_, policy)) = self
                    .mode_picker_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .copied()
                {
                    self.select_permission_mode(policy);
                } else {
                    self.mode_picker = None;
                }
            }
            return;
        }
        if self.target_picker.is_some() {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                if let Some((_, action)) = self
                    .target_picker_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .cloned()
                {
                    self.apply_target_picker_action(action);
                } else {
                    self.target_picker = None;
                }
            }
            return;
        }
        if let Some((pane_idx, _)) = self.pane_filter_picker {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                if let Some((_, filter)) = self
                    .pane_filter_picker_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .cloned()
                {
                    self.set_agent_pane_filter(pane_idx, filter);
                } else {
                    self.pane_filter_picker = None;
                }
            }
            return;
        }
        if self.msg_action_menu.is_some() {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                if let Some((_, action)) = self
                    .msg_action_menu_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .cloned()
                {
                    self.apply_msg_action(action);
                } else {
                    self.msg_action_menu = None;
                }
            }
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp => {
                if self.usage.open {
                    self.usage.scroll = self.usage.scroll.saturating_sub(3);
                } else if self.switcher.open {
                    self.switcher.sel = self.switcher.sel.saturating_sub(1);
                } else if self.thread_switcher.open {
                    self.thread_switcher.sel = self.thread_switcher.sel.saturating_sub(1);
                } else if self.focus == Focus::Dispatch {
                    if self
                        .active_dispatch_index()
                        .is_some_and(|i| self.dispatches[i].is_question())
                    {
                        self.dispatch_question_ui.scroll =
                            self.dispatch_question_ui.scroll.saturating_sub(3);
                        self.dispatch_question_ui.manual_scroll = true;
                    } else {
                        self.dispatch_scroll = self.dispatch_scroll.saturating_sub(3);
                    }
                } else if !self.perm_queue.is_empty()
                    && self.inline_prompt_rect.is_some_and(|r| r.contains(pos))
                {
                    self.perm_scroll = self.perm_scroll.saturating_sub(3);
                } else if !self.question_queue.is_empty()
                    && self.inline_prompt_rect.is_some_and(|r| r.contains(pos))
                {
                    self.question_ui.scroll = self.question_ui.scroll.saturating_sub(3);
                    self.question_ui.manual_scroll = true;
                } else if self.areas.thread_msgs.is_some_and(|r| r.contains(pos)) {
                    self.thread_scroll_up = self.thread_scroll_up.saturating_add(3);
                } else if !self.agent_panes.is_empty() {
                    if let Some(p) = self
                        .agent_panes
                        .iter_mut()
                        .find(|p| p.msgs_rect.contains(pos) || p.header_rect.contains(pos))
                    {
                        p.scroll_up = p.scroll_up.saturating_add(3);
                    } else if let Some(p) = self.agent_panes.get_mut(self.active_agent_pane) {
                        p.scroll_up = p.scroll_up.saturating_add(3);
                    }
                } else {
                    self.main_scroll_up = self.main_scroll_up.saturating_add(3);
                }
            }
            MouseEventKind::ScrollDown => {
                if self.usage.open {
                    self.usage.scroll = self.usage.scroll.saturating_add(3);
                } else if self.switcher.open {
                    self.ensure_switcher_archived();
                    let last = self.switcher_candidates().len().saturating_sub(1);
                    self.switcher.sel = (self.switcher.sel + 1).min(last);
                } else if self.thread_switcher.open {
                    let last = self.thread_switcher_candidates().len().saturating_sub(1);
                    self.thread_switcher.sel = (self.thread_switcher.sel + 1).min(last);
                } else if self.focus == Focus::Dispatch {
                    if self
                        .active_dispatch_index()
                        .is_some_and(|i| self.dispatches[i].is_question())
                    {
                        self.dispatch_question_ui.scroll =
                            self.dispatch_question_ui.scroll.saturating_add(3);
                        self.dispatch_question_ui.manual_scroll = true;
                    } else {
                        self.dispatch_scroll = self.dispatch_scroll.saturating_add(3);
                    }
                } else if !self.perm_queue.is_empty()
                    && self.inline_prompt_rect.is_some_and(|r| r.contains(pos))
                {
                    self.perm_scroll = self.perm_scroll.saturating_add(3);
                } else if !self.question_queue.is_empty()
                    && self.inline_prompt_rect.is_some_and(|r| r.contains(pos))
                {
                    self.question_ui.scroll = self.question_ui.scroll.saturating_add(3);
                    self.question_ui.manual_scroll = true;
                } else if self.areas.thread_msgs.is_some_and(|r| r.contains(pos)) {
                    self.thread_scroll_up = self.thread_scroll_up.saturating_sub(3);
                } else if !self.agent_panes.is_empty() {
                    if let Some(p) = self
                        .agent_panes
                        .iter_mut()
                        .find(|p| p.msgs_rect.contains(pos) || p.header_rect.contains(pos))
                    {
                        p.scroll_up = p.scroll_up.saturating_sub(3);
                    } else if let Some(p) = self.agent_panes.get_mut(self.active_agent_pane) {
                        p.scroll_up = p.scroll_up.saturating_sub(3);
                    }
                } else {
                    self.main_scroll_up = self.main_scroll_up.saturating_sub(3);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(&(_, yes)) = self.trust_hits.iter().find(|(r, _)| r.contains(pos)) {
                    self.answer_trust_card(yes);
                    return;
                }
                if self.effort.open {
                    self.on_click_effort(pos);
                    return;
                }
                if self.usage.open {
                    self.on_click_usage(pos);
                    return;
                }
                if self.switcher.open {
                    let query = self.switcher.query.clone();
                    let hit = self
                        .switcher
                        .hits
                        .iter()
                        .find(|(r, _)| r.contains(pos))
                        .map(|(_, id)| id.clone());
                    self.switcher.close();
                    if let Some(cid) = hit {
                        if cid == SWITCHER_NEW_ID {
                            self.create_new_channel(&query);
                        } else {
                            self.switch_channel(&cid);
                        }
                    }
                    return;
                }
                if let Some(&(_, did, action)) =
                    self.dispatch_hits.iter().find(|(r, _, _)| r.contains(pos))
                {
                    match action {
                        DispatchClick::Decision(dec) => self.resolve_dispatch_decision(did, dec),
                        DispatchClick::ToggleInspect => {
                            self.dispatch_perm_expanded = !self.dispatch_perm_expanded;
                            self.dispatch_scroll = 0;
                        }
                        DispatchClick::AnswerOption(opt_idx) => {
                            if self.dispatch_question_id != Some(did) {
                                self.dispatch_question_id = Some(did);
                                self.dispatch_question_ui.reset_all();
                            }
                            let reply_opt = self
                                .dispatches
                                .iter()
                                .find(|d| d.id == did)
                                .and_then(|d| d.question())
                                .and_then(|req| {
                                    let q = req.questions.get(self.dispatch_question_ui.q_idx)?;
                                    self.dispatch_question_ui.sync(q);
                                    if opt_idx >= q.options.len() {
                                        return None;
                                    }
                                    self.dispatch_question_ui.sel = opt_idx;
                                    if q.multi_select {
                                        self.dispatch_question_ui.checked[opt_idx] =
                                            !self.dispatch_question_ui.checked[opt_idx];
                                        None
                                    } else {
                                        match commit_question_answer(
                                            req,
                                            &mut self.dispatch_question_ui,
                                            q.options[opt_idx].label.clone(),
                                        ) {
                                            QuestionAction::Finished(r) => Some(r),
                                            _ => None,
                                        }
                                    }
                                });
                            if let Some(reply) = reply_opt {
                                self.resolve_dispatch_question(did, reply);
                            }
                        }
                        DispatchClick::AnswerOther => {
                            if self.dispatch_question_id != Some(did) {
                                self.dispatch_question_id = Some(did);
                                self.dispatch_question_ui.reset_all();
                            }
                            if let Some(len) = self
                                .dispatches
                                .iter()
                                .find(|d| d.id == did)
                                .and_then(|d| d.question())
                                .and_then(|req| req.questions.get(self.dispatch_question_ui.q_idx))
                                .map(|q| q.options.len())
                            {
                                self.dispatch_question_ui.sel = len;
                                self.dispatch_question_ui.typing_other = true;
                            }
                        }
                        DispatchClick::AnswerSubmit => {
                            let reply_opt = self
                                .dispatches
                                .iter()
                                .find(|d| d.id == did)
                                .and_then(|d| d.question())
                                .and_then(|req| {
                                    let q = req.questions.get(self.dispatch_question_ui.q_idx)?;
                                    self.dispatch_question_ui.sync(q);
                                    let ans =
                                        collect_multi_select_answer(q, &self.dispatch_question_ui);
                                    if ans.is_empty() {
                                        return None;
                                    }
                                    match commit_question_answer(
                                        req,
                                        &mut self.dispatch_question_ui,
                                        ans,
                                    ) {
                                        QuestionAction::Finished(r) => Some(r),
                                        _ => None,
                                    }
                                });
                            if let Some(reply) = reply_opt {
                                self.resolve_dispatch_question(did, reply);
                            }
                        }
                        DispatchClick::FocusModal => self.open_dispatch_modal(),
                        DispatchClick::Jump => {
                            if let Some(cid) = self
                                .dispatches
                                .iter()
                                .find(|d| d.id == did)
                                .map(|d| d.channel_id.clone())
                            {
                                self.close_dispatch_modal();
                                self.switch_channel(&cid);
                            }
                        }
                        DispatchClick::Snooze => self.snooze_dispatch(did),
                        DispatchClick::Dismiss => self.dismiss_dispatch(did),
                    }
                    return;
                }
                if self.focus == Focus::Dispatch {
                    self.close_dispatch_modal();
                    return;
                }
                if self.chan_pill_hit.is_some_and(|r| r.contains(pos)) {
                    self.header_flash = Some(("__chan__".into(), Instant::now()));
                    self.switcher.open_fresh();
                    return;
                }
                if self.dnd_hit.is_some_and(|r| r.contains(pos)) {
                    self.header_flash = Some(("__dnd__".into(), Instant::now()));
                    self.toggle_dnd();
                    return;
                }
                if self.dispatch_badge_hit.is_some_and(|r| r.contains(pos)) {
                    self.header_flash = Some(("__dispatch__".into(), Instant::now()));
                    self.open_dispatch_modal();
                    return;
                }
                if let Some((_, cid)) = self
                    .sidebar_chan_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .cloned()
                {
                    self.switch_channel(&cid);
                    return;
                }
                if let Some(&(_, root_id)) = self
                    .sidebar_thread_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                {
                    self.open_thread_pane(root_id);
                    return;
                }
                if self.main_jump_bottom_hit.is_some_and(|r| r.contains(pos)) {
                    self.focus = Focus::Main;
                    self.jump_to_latest(false);
                    return;
                }
                if self.thread_jump_bottom_hit.is_some_and(|r| r.contains(pos)) {
                    self.focus = Focus::Thread;
                    self.jump_to_latest(true);
                    return;
                }
                if let Some((_, name)) = self
                    .header_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .cloned()
                {
                    self.header_flash = Some((name.clone(), Instant::now()));
                    self.open_or_toggle_agent_pane(&name);
                    return;
                }
                if !self.agent_panes.is_empty() {
                    for idx in 0..self.agent_panes.len() {
                        if self.agent_panes[idx]
                            .close_hit
                            .is_some_and(|r| r.contains(pos))
                        {
                            self.close_agent_pane(idx);
                            return;
                        }
                        if self.agent_panes[idx]
                            .filter_hit
                            .is_some_and(|r| r.contains(pos))
                        {
                            self.active_agent_pane = idx;
                            let choices = self.pane_filter_choices(idx);
                            let sel = choices
                                .iter()
                                .position(|c| *c == self.agent_panes[idx].filter)
                                .unwrap_or(0);
                            self.mode_picker = None;
                            self.target_picker = None;
                            self.msg_action_menu = None;
                            self.pane_filter_picker = Some((idx, sel));
                            return;
                        }
                        if self.agent_panes[idx]
                            .jump_bottom_hit
                            .is_some_and(|r| r.contains(pos))
                        {
                            self.focus = Focus::Main;
                            self.active_agent_pane = idx;
                            self.jump_agent_pane_to_latest(idx);
                            return;
                        }
                        if self.agent_panes[idx].header_rect.contains(pos) {
                            self.focus = Focus::Main;
                            self.active_agent_pane = idx;
                            return;
                        }
                        if self.agent_panes[idx].msgs_rect.contains(pos) {
                            self.active_agent_pane = idx;
                        }
                    }
                }
                if !self.perm_queue.is_empty() {
                    if self.perm_inspect_hit.is_some_and(|r| r.contains(pos)) {
                        self.perm_expanded = !self.perm_expanded;
                        self.perm_scroll = 0;
                        return;
                    }
                    if let Some((_, dec)) = self
                        .perm_hits
                        .iter()
                        .find(|(r, _)| r.contains(pos))
                        .copied()
                    {
                        self.resolve_permission(dec);
                    }
                    return;
                }
                if !self.question_queue.is_empty() {
                    if let Some((_, hit)) = self
                        .question_hits
                        .iter()
                        .find(|(r, _)| r.contains(pos))
                        .copied()
                    {
                        let action = if let Some(req) = self.question_queue.front() {
                            if let Some(q) = req.questions.get(self.question_ui.q_idx) {
                                self.question_ui.sync(q);
                                match hit {
                                    QuestionHit::Option(i) if i < q.options.len() => {
                                        self.question_ui.sel = i;
                                        if q.multi_select {
                                            self.question_ui.checked[i] =
                                                !self.question_ui.checked[i];
                                            QuestionAction::None
                                        } else {
                                            commit_question_answer(
                                                req,
                                                &mut self.question_ui,
                                                q.options[i].label.clone(),
                                            )
                                        }
                                    }
                                    QuestionHit::Other => {
                                        self.question_ui.sel = q.options.len();
                                        self.question_ui.typing_other = true;
                                        QuestionAction::None
                                    }
                                    QuestionHit::Submit => {
                                        let ans = collect_multi_select_answer(q, &self.question_ui);
                                        if ans.is_empty() {
                                            QuestionAction::None
                                        } else {
                                            commit_question_answer(req, &mut self.question_ui, ans)
                                        }
                                    }
                                    _ => QuestionAction::None,
                                }
                            } else {
                                QuestionAction::None
                            }
                        } else {
                            QuestionAction::None
                        };
                        if let QuestionAction::Finished(reply) = action {
                            self.resolve_question(reply);
                        }
                    }
                    return;
                }
                if self.thread_switcher.open {
                    let hit = self
                        .thread_switcher
                        .hits
                        .iter()
                        .find(|(r, _)| r.contains(pos))
                        .map(|(_, id)| *id);
                    self.thread_switcher.close();
                    if let Some(id) = hit {
                        self.open_thread_pane(id);
                    }
                    return;
                }
                if let Some(&(_, i)) = self.slash_hits.iter().find(|(r, _)| r.contains(pos))
                    && let Some(sp) = self.slash_popup()
                    && let Some(item) = sp.items.get(i).cloned()
                {
                    return self.accept_slash(&item);
                }
                if let Some(&(_, i)) = self.mention_hits.iter().find(|(r, _)| r.contains(pos))
                    && let Some(p) = self.mention_popup()
                    && let Some(opt) = p.options.get(i)
                {
                    return self.accept_mention(p.at, &opt.handle);
                }
                if self.prompt_target_hit.is_some_and(|r| r.contains(pos)) {
                    self.focus = Focus::Main;
                    self.open_target_picker();
                    return;
                }
                if self.prompt_effort_hit.is_some_and(|r| r.contains(pos)) {
                    self.mode_picker = None;
                    self.target_picker = None;
                    self.pane_filter_picker = None;
                    self.msg_action_menu = None;
                    self.open_effort_picker(None);
                    return;
                }
                if let Some((_, name)) = self
                    .running_hits
                    .iter()
                    .find(|(r, _)| r.contains(pos))
                    .cloned()
                {
                    self.jump_to_running(&name);
                    return;
                }
                if self.thread_post_hit.is_some_and(|r| r.contains(pos)) {
                    if let Some(root) = self.open_thread {
                        self.post_thread_outcome(root);
                    }
                    return;
                }
                if self.thread_close_hit.is_some_and(|r| r.contains(pos)) {
                    self.open_thread = None;
                    self.focus = Focus::Main;
                    return;
                }
                if self.checkbox_hit.is_some_and(|r| r.contains(pos)) {
                    self.thread_also_main = !self.thread_also_main;
                    return;
                }
                // Priority order on timeline rows:
                // 1) Sticky trace collapse bar (paints over the full top row),
                // 2) Message hover action pills (`⋯ Actions ▾` / `↳ Thread`),
                // 3) Regular inline trace rows.
                if let Some((_, id, target, reanchor)) = self
                    .trace_hits
                    .iter()
                    .find(|(r, _, _, sticky)| *sticky && r.contains(pos))
                    .copied()
                {
                    self.toggle_trace(id, target, reanchor);
                    return;
                }
                if let Some(hit) = self
                    .msg_action_hits
                    .iter()
                    .find(|h| h.rect.contains(pos))
                    .cloned()
                {
                    self.open_msg_action_menu(hit);
                    return;
                }
                if let Some((_, id, target, reanchor)) = self
                    .trace_hits
                    .iter()
                    .find(|(r, _, _, _)| r.contains(pos))
                    .copied()
                {
                    self.toggle_trace(id, target, reanchor);
                    return;
                }
                if self.areas.thread_input.is_some_and(|r| r.contains(pos))
                    || self.areas.thread_msgs.is_some_and(|r| r.contains(pos))
                {
                    if self.open_thread.is_some() {
                        self.focus = Focus::Thread;
                    }
                } else if self.areas.main_input.contains(pos) || self.areas.main_msgs.contains(pos)
                {
                    self.focus = Focus::Main;
                }
            }
            _ => {}
        }
    }
}
