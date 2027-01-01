//! Creating, switching, archiving and renaming channels; channel and thread switchers.

use super::*;

pub(super) struct SwitcherEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) dir: String,
    pub(super) rank: u8,
    pub(super) status: String,
    pub(super) is_active: bool,
    pub(super) archived: bool,
    pub(super) is_new: bool,
}

impl ChannelApp {
    pub(super) fn on_key_switcher(&mut self, k: KeyEvent) {
        if key_matches(self.keys.channels, k) {
            self.switcher.close();
            return;
        }
        self.ensure_switcher_archived();
        let items = self.switcher_candidates();
        let n = items.len();
        let last = n.saturating_sub(1);
        if let Some(cid) = self.switcher.renaming.clone() {
            match k.code {
                KeyCode::Esc => {
                    self.switcher.renaming = None;
                    self.switcher.rename_buf.clear();
                }
                KeyCode::Enter => {
                    let buf = self.switcher.rename_buf.clone();
                    self.switcher.renaming = None;
                    self.switcher.rename_buf.clear();
                    match self.rename_channel_by_id(&cid, &buf) {
                        Ok(msg) => self.say(msg),
                        Err(e) => self.say(format!("{e:#}")),
                    }
                }
                KeyCode::Backspace => {
                    self.switcher.rename_buf.pop();
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.switcher.rename_buf.clear();
                }
                KeyCode::Char(c)
                    if !k.modifiers.contains(KeyModifiers::CONTROL) && !c.is_whitespace() =>
                {
                    self.switcher.rename_buf.push(c);
                }
                _ => {}
            }
            return;
        }
        if self.switcher.searching {
            match k.code {
                KeyCode::Esc => {
                    self.switcher.searching = false;
                }
                KeyCode::Up => {
                    self.switcher.sel = self.switcher.sel.saturating_sub(1);
                }
                KeyCode::Char('p') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.switcher.sel = self.switcher.sel.saturating_sub(1);
                }
                KeyCode::Down if n > 0 => {
                    self.switcher.sel = (self.switcher.sel + 1).min(last);
                }
                KeyCode::Char('n') if k.modifiers.contains(KeyModifiers::CONTROL) && n > 0 => {
                    self.switcher.sel = (self.switcher.sel + 1).min(last);
                }
                KeyCode::Enter => {
                    let query = self.switcher.query.clone();
                    let chosen = items
                        .get(self.switcher.sel.min(last))
                        .map(|c| (c.is_new, c.id.clone()));
                    self.switcher.close();
                    if let Some((is_new, cid)) = chosen {
                        if is_new {
                            self.create_new_channel(&query);
                        } else {
                            self.switch_channel(&cid);
                        }
                    }
                }
                KeyCode::Backspace => {
                    self.switcher.query.pop();
                    self.switcher.sel = 0;
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.switcher.query.clear();
                    self.switcher.sel = 0;
                }
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.switcher.query.push(c);
                    self.switcher.sel = 0;
                }
                _ => {}
            }
            return;
        }
        // Normal (Vim movement) mode
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.switcher.close(),
            KeyCode::Char('/') => {
                self.switcher.searching = true;
            }
            KeyCode::Char('r') => {
                if let Some(item) = items.get(self.switcher.sel.min(last))
                    && !item.is_new
                {
                    self.switcher.renaming = Some(item.id.clone());
                    self.switcher.rename_buf = item.name.clone();
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.switcher.sel = self.switcher.sel.saturating_sub(1);
            }
            KeyCode::Char('p') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.switcher.sel = self.switcher.sel.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') if n > 0 => {
                self.switcher.sel = (self.switcher.sel + 1).min(last);
            }
            KeyCode::Char('n') if k.modifiers.contains(KeyModifiers::CONTROL) && n > 0 => {
                self.switcher.sel = (self.switcher.sel + 1).min(last);
            }
            KeyCode::Char('g') | KeyCode::Home => {
                self.switcher.sel = 0;
            }
            KeyCode::Char('G') | KeyCode::End => {
                self.switcher.sel = last;
            }
            KeyCode::Char('d') if k.modifiers.contains(KeyModifiers::CONTROL) && n > 0 => {
                self.switcher.sel = (self.switcher.sel + 5).min(last);
            }
            KeyCode::PageDown if n > 0 => {
                self.switcher.sel = (self.switcher.sel + 5).min(last);
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.switcher.sel = self.switcher.sel.saturating_sub(5);
            }
            KeyCode::PageUp => {
                self.switcher.sel = self.switcher.sel.saturating_sub(5);
            }
            KeyCode::Backspace if !self.switcher.query.is_empty() => {
                self.switcher.query.clear();
                self.switcher.sel = 0;
            }
            KeyCode::Enter => {
                let query = self.switcher.query.clone();
                let chosen = items
                    .get(self.switcher.sel.min(last))
                    .map(|c| (c.is_new, c.id.clone()));
                self.switcher.close();
                if let Some((is_new, cid)) = chosen {
                    if is_new {
                        self.create_new_channel(&query);
                    } else {
                        self.switch_channel(&cid);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn thread_switcher_candidates(&self) -> Vec<(u64, usize, u64, String)> {
        let q = self.thread_switcher.query.trim().to_ascii_lowercase();
        let all = self.state.threaded_roots();
        if q.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|(root, _, _, quote)| {
                let id_str = format!("#{root}");
                id_str.contains(&q)
                    || root.to_string().contains(&q)
                    || quote.to_ascii_lowercase().contains(&q)
                    || self
                        .state
                        .thread_replies(*root)
                        .iter()
                        .any(|m| m.text.to_ascii_lowercase().contains(&q))
            })
            .collect()
    }

    pub(super) fn on_key_thread_switcher(&mut self, k: KeyEvent) {
        if key_matches(self.keys.threads, k) {
            self.thread_switcher.close();
            return;
        }
        let items = self.thread_switcher_candidates();
        let n = items.len();
        let last = n.saturating_sub(1);
        if self.thread_switcher.searching {
            match k.code {
                KeyCode::Esc => {
                    self.thread_switcher.searching = false;
                }
                KeyCode::Up => {
                    self.thread_switcher.sel = self.thread_switcher.sel.saturating_sub(1);
                }
                KeyCode::Char('p') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.thread_switcher.sel = self.thread_switcher.sel.saturating_sub(1);
                }
                KeyCode::Down if n > 0 => {
                    self.thread_switcher.sel = (self.thread_switcher.sel + 1).min(last);
                }
                KeyCode::Char('n') if k.modifiers.contains(KeyModifiers::CONTROL) && n > 0 => {
                    self.thread_switcher.sel = (self.thread_switcher.sel + 1).min(last);
                }
                KeyCode::Enter => {
                    let chosen = items.get(self.thread_switcher.sel.min(last)).map(|t| t.0);
                    self.thread_switcher.close();
                    if let Some(id) = chosen {
                        self.open_thread_pane(id);
                    }
                }
                KeyCode::Backspace => {
                    self.thread_switcher.query.pop();
                    self.thread_switcher.sel = 0;
                }
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.thread_switcher.query.clear();
                    self.thread_switcher.sel = 0;
                }
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.thread_switcher.query.push(c);
                    self.thread_switcher.sel = 0;
                }
                _ => {}
            }
            return;
        }
        // Normal (Vim movement) mode
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.thread_switcher.close(),
            KeyCode::Char('/') => {
                self.thread_switcher.searching = true;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.thread_switcher.sel = self.thread_switcher.sel.saturating_sub(1);
            }
            KeyCode::Char('p') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.thread_switcher.sel = self.thread_switcher.sel.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') if n > 0 => {
                self.thread_switcher.sel = (self.thread_switcher.sel + 1).min(last);
            }
            KeyCode::Char('n') if k.modifiers.contains(KeyModifiers::CONTROL) && n > 0 => {
                self.thread_switcher.sel = (self.thread_switcher.sel + 1).min(last);
            }
            KeyCode::Char('g') | KeyCode::Home => {
                self.thread_switcher.sel = 0;
            }
            KeyCode::Char('G') | KeyCode::End => {
                self.thread_switcher.sel = last;
            }
            KeyCode::Char('d') if k.modifiers.contains(KeyModifiers::CONTROL) && n > 0 => {
                self.thread_switcher.sel = (self.thread_switcher.sel + 5).min(last);
            }
            KeyCode::PageDown if n > 0 => {
                self.thread_switcher.sel = (self.thread_switcher.sel + 5).min(last);
            }
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.thread_switcher.sel = self.thread_switcher.sel.saturating_sub(5);
            }
            KeyCode::PageUp => {
                self.thread_switcher.sel = self.thread_switcher.sel.saturating_sub(5);
            }
            KeyCode::Backspace if !self.thread_switcher.query.is_empty() => {
                self.thread_switcher.query.clear();
                self.thread_switcher.sel = 0;
            }
            KeyCode::Enter => {
                let chosen = items.get(self.thread_switcher.sel.min(last)).map(|t| t.0);
                self.thread_switcher.close();
                if let Some(id) = chosen {
                    self.open_thread_pane(id);
                }
            }
            KeyCode::Char(c @ '1'..='9') => {
                let i = (c as usize) - ('1' as usize);
                if let Some((id, _, _, _)) = items.get(i) {
                    self.thread_switcher.close();
                    self.open_thread_pane(*id);
                }
            }
            _ => {}
        }
    }

    pub(super) fn resolve_channel_id(&self, query: &str) -> Option<String> {
        let q = query.trim().trim_start_matches('#').to_ascii_lowercase();
        if q.is_empty() {
            return None;
        }
        if self.state.id.to_ascii_lowercase() == q
            || self.state.display_name().to_ascii_lowercase() == q
        {
            return Some(self.state.id.clone());
        }
        for (cid, slot) in &self.bg_channels {
            if cid.to_ascii_lowercase() == q || slot.state.display_name().to_ascii_lowercase() == q
            {
                return Some(cid.clone());
            }
        }
        if let Some(store) = &self.store
            && let Ok(all) = store.list_archived_summaries(&self.open_order)
        {
            for st in all {
                if st.id.to_ascii_lowercase() == q || st.display_name().to_ascii_lowercase() == q {
                    return Some(st.id);
                }
            }
        }
        None
    }

    pub(super) fn rename_channel_by_id(
        &mut self,
        channel_id: &str,
        new_name: &str,
    ) -> Result<String> {
        let slug = new_name.trim().trim_start_matches('#');
        if slug.is_empty() || slug.chars().any(char::is_whitespace) {
            anyhow::bail!("channel name must be non-empty without spaces");
        }
        if channel_id == self.state.id {
            let old = self.state.display_name().to_string();
            self.state.name = slug.to_string();
            for d in &mut self.dispatches {
                if d.channel_id == channel_id {
                    d.channel_name = slug.to_string();
                }
            }
            self.save();
            self.save_workspace();
            return Ok(format!("Renamed #{old} → #{slug}"));
        }
        if let Some(slot) = self.bg_channels.get_mut(channel_id) {
            let old = slot.state.display_name().to_string();
            slot.state.name = slug.to_string();
            let snapshot = slot.state.clone();
            for d in &mut self.dispatches {
                if d.channel_id == channel_id {
                    d.channel_name = slug.to_string();
                }
            }
            self.save_channel_state(&snapshot);
            self.save_workspace();
            return Ok(format!("Renamed #{old} → #{slug}"));
        }
        if let Some(store) = self.store.clone() {
            self.flush_persistence();
            let mut st = store.load(channel_id)?;
            let old = st.display_name().to_string();
            st.name = slug.to_string();
            self.save_channel_state(&st);
            self.flush_persistence();
            if self.failed_save_channels.contains(channel_id) {
                anyhow::bail!("couldn't save #{old}, so it wasn't renamed");
            }
            self.switcher.archived_cache = None;
            return Ok(format!("Renamed archived #{old} → #{slug}"));
        }
        anyhow::bail!("channel `{channel_id}` not found")
    }

    /// A new channel with the configured agents whose CLIs are installed.
    fn fresh_channel(&self) -> ChannelState {
        let mut st = ChannelState::from_config(&self.channel_cfg);
        st.prune_missing_clis();
        st
    }

    pub(super) fn create_new_channel(&mut self, arg: &str) {
        let tokens: Vec<&str> = arg.split_whitespace().collect();
        let mut name = String::new();
        let mut use_worktree = false;
        let mut explicit_dir: Option<String> = None;

        for tok in tokens {
            if tok == "--worktree" || tok == "-w" {
                use_worktree = true;
            } else if name.is_empty() && !tok.starts_with('/') && !tok.starts_with('.') {
                name = tok.trim_start_matches('#').to_string();
            } else if explicit_dir.is_none() {
                explicit_dir = Some(tok.to_string());
            }
        }

        let mut st = self.fresh_channel();
        st.name = name.clone();
        if use_worktree {
            let base = explicit_dir.as_deref().unwrap_or(self.state.cwd.as_str());
            let folder = if base.trim().is_empty() {
                self.state.effective_cwd()
            } else {
                base.to_string()
            };
            // `git worktree add` can run the repository's own hooks.
            if !self.trust.is_trusted(&folder) {
                self.say(format!(
                    "Trust {folder} first: open it with /new <name> {folder}"
                ));
                return;
            }
            match create_git_worktree(base, &name) {
                Ok((wt_path, branch)) => {
                    st.cwd = wt_path.to_string_lossy().into_owned();
                    st.worktree_branch = Some(branch);
                    if st.name.is_empty() {
                        st.name = wt_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("worktree")
                            .to_string();
                    }
                }
                Err(e) => {
                    self.say(format!("Couldn't create worktree: {e:#}"));
                    return;
                }
            }
        } else if let Some(dir) = explicit_dir {
            let expanded = if let Some(rest) = dir.strip_prefix("~/")
                && let Ok(home) = std::env::var("HOME")
            {
                PathBuf::from(home).join(rest)
            } else {
                PathBuf::from(&dir)
            };
            if !expanded.is_dir() {
                self.say(format!("Directory not found: {}", expanded.display()));
                return;
            }
            let canon = std::fs::canonicalize(&expanded).unwrap_or(expanded);
            st.cwd = canon.to_string_lossy().into_owned();
        } else {
            st.cwd = self.state.effective_cwd();
        }
        seed_welcome_message(&mut st);
        let new_id = st.id.clone();
        let label = st.display_name().to_string();
        let wt_note = st
            .worktree_branch
            .as_ref()
            .map(|b| format!(" (worktree {b})"))
            .unwrap_or_default();
        self.save_channel_state(&st);
        self.open_order.push(new_id.clone());
        self.bg_channels
            .insert(new_id.clone(), ChannelSlot::from_state(st));
        self.switch_channel(&new_id);
        self.say(format!("Opened #{label}{wt_note}"));
    }

    pub(super) fn switch_channel(&mut self, target_id: &str) {
        if target_id == self.state.id {
            self.state.mark_read();
            return;
        }
        if !self.bg_channels.contains_key(target_id) {
            self.flush_persistence();
            let loaded = self.store.as_ref().and_then(|s| s.load(target_id).ok());
            let Some(mut st) = loaded else {
                self.say(format!("Channel `{target_id}` not found"));
                return;
            };
            st.sync_installed_defaults(&self.channel_cfg);
            self.archived_channels.retain(|id| id != target_id);
            if !self.open_order.iter().any(|id| id == target_id) {
                self.open_order.push(target_id.to_string());
            }
            self.bg_channels
                .insert(target_id.to_string(), ChannelSlot::from_state(st));
        }

        self.state.draft = self.main_input.text.clone();
        self.state.mark_read();
        self.save();

        let Some(next) = self.bg_channels.remove(target_id) else {
            return;
        };
        let old_id = self.state.id.clone();
        let old_slot = self.activate_slot(next);
        self.bg_channels.insert(old_id.clone(), old_slot);
        self.last_channel_id = Some(old_id);
        self.state.mark_read();
        self.save();
        self.save_workspace();
    }

    /// Makes `next` the channel on screen and returns the one it replaces.
    /// Every per-channel field moves here, so no path can leave one behind.
    fn activate_slot(&mut self, next: ChannelSlot) -> ChannelSlot {
        let previous = ChannelSlot {
            state: std::mem::replace(&mut self.state, next.state),
            main_input: std::mem::replace(&mut self.main_input, next.main_input),
            main_to_thread: std::mem::replace(&mut self.main_to_thread, next.main_to_thread),
            thread_input: std::mem::replace(&mut self.thread_input, next.thread_input),
            thread_also_main: std::mem::replace(&mut self.thread_also_main, next.thread_also_main),
            open_thread: std::mem::replace(&mut self.open_thread, next.open_thread),
            agent_panes: std::mem::replace(
                &mut self.agent_panes,
                next.agent_panes
                    .into_iter()
                    .map(AgentPane::restore)
                    .collect(),
            )
            .into_iter()
            .map(|p| p.save())
            .collect(),
            last_agent_view: std::mem::replace(&mut self.last_agent_view, next.last_agent_view),
            hidden_agent_unread: std::mem::replace(
                &mut self.hidden_agent_unread,
                next.hidden_agent_unread,
            ),
            main_scroll_up: std::mem::replace(&mut self.main_scroll_up, next.main_scroll_up),
            thread_scroll_up: std::mem::replace(&mut self.thread_scroll_up, next.thread_scroll_up),
            main_last_scroll_ctx: std::mem::replace(
                &mut self.main_last_scroll_ctx,
                next.main_last_scroll_ctx,
            ),
            thread_last_scroll_ctx: std::mem::replace(
                &mut self.thread_last_scroll_ctx,
                next.thread_last_scroll_ctx,
            ),
            main_new_below: std::mem::replace(&mut self.main_new_below, next.main_new_below),
            thread_new_below: std::mem::replace(&mut self.thread_new_below, next.thread_new_below),
            running: std::mem::replace(&mut self.running, next.running),
            pending: std::mem::replace(&mut self.pending, next.pending),
            perm_queue: std::mem::replace(&mut self.perm_queue, next.perm_queue),
            question_queue: std::mem::replace(&mut self.question_queue, next.question_queue),
            always_allowed: std::mem::replace(&mut self.always_allowed, next.always_allowed),
            live_policy: std::mem::replace(&mut self.live_policy, next.live_policy),
            expanded_traces: std::mem::replace(&mut self.expanded_traces, next.expanded_traces),
            last_done: None,
        };
        self.perm_scroll = 0;
        self.question_ui.reset_all();
        self.history_idx = None;
        self.stop_picker = false;
        self.active_agent_pane = default_active_agent_pane(&self.agent_panes);
        self.pane_filter_picker = None;
        self.target_picker = None;
        self.msg_action_menu = None;
        self.thread_switcher.close();
        if self.open_thread.is_none() && self.focus == Focus::Thread {
            self.focus = Focus::Main;
        }
        if self.focus == Focus::Dispatch {
            self.focus = Focus::Main;
        }

        let mut kept = VecDeque::new();
        while let Some(d) = self.dispatches.pop_front() {
            if d.channel_id == self.state.id {
                match d.kind {
                    DispatchKind::Permission(req) => self.perm_queue.push_back(req),
                    DispatchKind::Question(qreq) => self.question_queue.push_back(qreq),
                    DispatchKind::Error { .. } => {}
                }
            } else {
                kept.push_back(d);
            }
        }
        self.dispatches = kept;
        previous
    }

    /// Archives (or deletes if unused) the active channel right before quitting
    /// from `/done` on the last open channel, without creating a spare channel.
    pub(super) fn archive_active_channel_for_quit(&mut self) {
        let archived_id = self.state.id.clone();
        self.state.draft = self.main_input.text.clone();
        self.state.mark_read();
        let unused = self.state.is_unused();
        if unused {
            self.delete_channel_files(&archived_id);
            self.archived_channels.retain(|id| id != &archived_id);
        } else {
            self.save();
            if !self.archived_channels.contains(&archived_id) {
                self.archived_channels.push(archived_id.clone());
            }
        }
        self.open_order.retain(|id| id != &archived_id);
        self.dispatches.retain(|d| d.channel_id != archived_id);
        self.skip_active_save_on_shutdown = true;
        self.save_workspace();
    }

    pub(super) fn archive_active_channel(&mut self) {
        if !self.running.is_empty() {
            return self.say(if self.daemon_mode {
                "Stop running turns (Esc) before archiving, or use /detach"
            } else {
                "Stop running turns (Esc) before archiving this channel"
            });
        }
        let archived_id = self.state.id.clone();
        let archived_name = self.state.display_name().to_string();
        let wt_note = self
            .state
            .worktree_branch
            .as_ref()
            .map(|b| format!(" (worktree branch `{b}` preserved)"))
            .unwrap_or_default();
        self.state.draft = self.main_input.text.clone();
        self.state.mark_read();
        let unused = self.state.is_unused();
        if unused {
            self.delete_channel_files(&archived_id);
        } else {
            self.save();
        }

        self.open_order.retain(|id| id != &archived_id);
        if self.last_channel_id.as_deref() == Some(archived_id.as_str()) {
            self.last_channel_id = None;
        }
        if unused {
            self.archived_channels.retain(|id| id != &archived_id);
        } else if !self.archived_channels.contains(&archived_id) {
            self.archived_channels.push(archived_id.clone());
        }
        self.dispatches.retain(|d| d.channel_id != archived_id);

        let next = self
            .open_order
            .first()
            .and_then(|id| self.bg_channels.remove(id))
            .unwrap_or_else(|| {
                let mut fresh = self.fresh_channel();
                seed_welcome_message(&mut fresh);
                self.open_order.push(fresh.id.clone());
                ChannelSlot::from_state(fresh)
            });
        self.activate_slot(next);
        self.state.mark_read();
        self.save();
        self.save_workspace();
        if unused {
            self.say(format!("Closed unused #{archived_name}"));
        } else {
            self.say(format!(
                "Archived #{archived_name}{wt_note} — reopen anytime via C-\\ k"
            ));
        }
    }

    pub(super) fn switch_to_previous_channel(&mut self) {
        if let Some(prev) = self.last_channel_id.clone()
            && prev != self.state.id
            && self.open_order.iter().any(|id| id == &prev)
        {
            self.switch_channel(&prev);
        } else {
            self.say("No previous channel visited yet");
        }
    }

    pub(super) fn cycle_channel(&mut self, delta: isize) {
        let n = self.open_order.len();
        if n <= 1 {
            self.say("Only 1 channel open — use /new <name> to add another");
            return;
        }
        let cur = self
            .open_order
            .iter()
            .position(|id| id == &self.state.id)
            .unwrap_or(0);
        let next = (cur as isize + delta).rem_euclid(n as isize) as usize;
        let target = self.open_order[next].clone();
        self.switch_channel(&target);
    }

    pub(super) fn jump_next_attention(&mut self) {
        let mut best: Option<(u8, usize, String)> = None;
        for (idx, cid) in self.open_order.iter().enumerate() {
            if cid == &self.state.id {
                continue;
            }
            let Some(slot) = self.bg_channels.get(cid) else {
                continue;
            };
            let rank = attention_rank(
                self.channel_has_blocker(cid),
                slot.state.interrupted,
                slot.state.has_unread(),
                !slot.running.is_empty(),
            );
            if best.as_ref().is_none_or(|(br, _, _)| rank < *br) {
                best = Some((rank, idx, cid.clone()));
            }
        }
        if let Some((rank, _, cid)) = best {
            self.switch_channel(&cid);
            let why = match rank {
                0 => "needs attention",
                1 => "interrupted",
                2 => "unread",
                3 => "running",
                _ => "switched",
            };
            self.say(format!("Jumped to #{} ({why})", self.state.display_name()));
        } else {
            self.say("No other open channels");
        }
    }

    /// Loads archived channel summaries from disk once per open switcher modal
    /// so scrolling, filtering, and spinner frames do zero disk I/O.
    pub(super) fn ensure_switcher_archived(&mut self) {
        if self.switcher.archived_cache.is_some() {
            return;
        }
        #[cfg(test)]
        {
            self.switcher.archived_loads += 1;
        }
        self.flush_persistence();
        let list = self
            .store
            .as_ref()
            .and_then(|s| s.list_archived_summaries(&self.open_order).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|s| hud::ArchivedEntry {
                name: s.display_name().to_string(),
                dir: short_dir_name(&s.effective_cwd()),
                id: s.id,
            })
            .collect();
        self.switcher.archived_cache = Some(list);
    }

    pub(super) fn switcher_candidates(&self) -> Vec<SwitcherEntry> {
        self.switcher_candidates_with_totals().0
    }

    /// Returns `(selectable_entries, total_archived_matching)`. When the search
    /// query is empty, at most the 5 most recent used archived channels are
    /// included so the modal stays compact; searching shows every match.
    pub(super) fn switcher_candidates_with_totals(&self) -> (Vec<SwitcherEntry>, usize) {
        let q = self.switcher.query.trim().to_ascii_lowercase();
        let mut out = Vec::new();
        for cid in &self.open_order {
            let (name, cwd, rank, status, is_active) = if cid == &self.state.id {
                let rank = attention_rank(
                    self.channel_has_blocker(cid),
                    self.state.interrupted,
                    false,
                    !self.running.is_empty(),
                );
                let st = self.channel_activity_text(&self.state, &self.running, cid, true);
                (
                    self.state.display_name().to_string(),
                    self.state.effective_cwd(),
                    rank,
                    st,
                    true,
                )
            } else if let Some(slot) = self.bg_channels.get(cid) {
                let rank = attention_rank(
                    self.channel_has_blocker(cid),
                    slot.state.interrupted,
                    slot.state.has_unread(),
                    !slot.running.is_empty(),
                );
                let st = self.channel_activity_text(&slot.state, &slot.running, cid, false);
                (
                    slot.state.display_name().to_string(),
                    slot.state.effective_cwd(),
                    rank,
                    st,
                    false,
                )
            } else {
                continue;
            };
            let dir = short_dir_name(&cwd);
            if q.is_empty()
                || name.to_ascii_lowercase().contains(&q)
                || dir.to_ascii_lowercase().contains(&q)
                || status.to_ascii_lowercase().contains(&q)
            {
                out.push(SwitcherEntry {
                    id: cid.clone(),
                    name,
                    dir,
                    rank,
                    status,
                    is_active,
                    archived: false,
                    is_new: false,
                });
            }
        }
        let raw_q = self.switcher.query.trim();
        let (new_name, new_status) = if raw_q.is_empty() {
            (
                "new channel".to_string(),
                "create a new channel".to_string(),
            )
        } else {
            (
                format!("new \"{raw_q}\""),
                "create & switch (supports [dir] [--worktree])".to_string(),
            )
        };
        out.push(SwitcherEntry {
            id: SWITCHER_NEW_ID.into(),
            name: new_name,
            dir: String::new(),
            rank: 6,
            status: new_status,
            is_active: false,
            archived: false,
            is_new: true,
        });
        let mut total_archived = 0usize;
        const ARCHIVED_UNFILTERED_CAP: usize = 5;
        let fallback_archived;
        let archived: &[hud::ArchivedEntry] = match self.switcher.archived_cache.as_deref() {
            Some(cached) => cached,
            None => {
                fallback_archived = self
                    .store
                    .as_ref()
                    .and_then(|s| s.list_archived_summaries(&self.open_order).ok())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|s| hud::ArchivedEntry {
                        name: s.display_name().to_string(),
                        dir: short_dir_name(&s.effective_cwd()),
                        id: s.id,
                    })
                    .collect::<Vec<_>>();
                &fallback_archived
            }
        };
        for st in archived {
            if q.is_empty()
                || st.name.to_ascii_lowercase().contains(&q)
                || st.dir.to_ascii_lowercase().contains(&q)
            {
                total_archived += 1;
                if !q.is_empty() || total_archived <= ARCHIVED_UNFILTERED_CAP {
                    out.push(SwitcherEntry {
                        id: st.id.clone(),
                        name: st.name.clone(),
                        dir: st.dir.clone(),
                        rank: 5,
                        status: "archived".into(),
                        is_active: false,
                        archived: true,
                        is_new: false,
                    });
                }
            }
        }
        (out, total_archived)
    }

    pub(super) fn channel_activity_text(
        &self,
        state: &ChannelState,
        running: &BTreeMap<String, RunningTurn>,
        cid: &str,
        is_active: bool,
    ) -> String {
        if let Some(d) = self.dispatches.iter().find(|d| d.channel_id == cid) {
            return format!("{}: {}", d.member(), truncate_chars(&d.headline(), 36));
        }
        if is_active && let Some(req) = self.perm_queue.front() {
            return format!("{}: {}?", req.member, req.tool_name);
        }
        if is_active && let Some(qreq) = self.question_queue.front() {
            return format!("{}: question?", qreq.member);
        }
        if state.interrupted {
            return "interrupted · resume?".into();
        }
        if let Some((member, r)) = running.iter().next() {
            let phase = match &r.tool {
                Some(t) => tool_verb(t, false).0.to_string(),
                None if r.thinking => "thinking".into(),
                None => "working".into(),
            };
            return format!("{member}: {phase} ({}s)", r.started.elapsed().as_secs());
        }
        if !is_active && state.has_unread() {
            if let Some(last) = state
                .messages
                .iter()
                .rev()
                .find(|m| m.author != "you" && m.author != "system")
            {
                return format!("{} replied", last.author);
            }
            return "unread".into();
        }
        if !state.queued_inputs.is_empty() {
            return format!("{} queued", state.queued_inputs.len());
        }
        if !state.draft.is_empty() {
            return "draft saved".into();
        }
        "idle".into()
    }
}
