//! Turn queues, the single-writer lock, and starting or stopping agent turns.

use super::*;

fn turn_is_native_slash(state: &ChannelState, turn: &PendingTurn) -> bool {
    turn.thread_root.is_none() && state.is_native_slash_msg(&turn.member, turn.up_to_msg_id)
}

pub(super) fn push_pending_coalesced(
    state: &ChannelState,
    pending: &mut VecDeque<PendingTurn>,
    turn: PendingTurn,
) {
    // Native CLI slash commands (`//compact`, `//usage`, …) must run in order
    // as standalone turns and never coalesce with adjacent commands or prose.
    if turn_is_native_slash(state, &turn) {
        pending.push_back(turn);
        return;
    }
    // Only coalesce into the latest matching entry if it is NOT a native slash
    // command, so prose queued after a `//cmd` still runs after that command.
    if let Some(p) = pending.iter_mut().rev().find(|p| {
        p.member == turn.member
            && p.thread_root == turn.thread_root
            && p.barrier_id == turn.barrier_id
    }) && !turn_is_native_slash(state, p)
    {
        p.up_to_msg_id = p.up_to_msg_id.max(turn.up_to_msg_id);
        p.auto_hops = p.auto_hops.min(turn.auto_hops);
        p.also_main |= turn.also_main;
    } else {
        pending.push_back(turn);
    }
}

/// Flushes pre-delivery `queued_inputs` whose target(s) are now free into
/// `state.messages` and queues one coalesced `PendingTurn` per target so all
/// queued follow-ups arrive in a single batched prompt.
pub(super) fn flush_ready_queued_inputs(
    state: &mut ChannelState,
    running: &BTreeMap<String, RunningTurn>,
    pending: &mut VecDeque<PendingTurn>,
    writer_busy: bool,
) -> bool {
    if state.queued_inputs.is_empty() {
        return false;
    }
    let member_ready = |m: &str, scope: Option<u64>| {
        !running.contains_key(m) && !(scope.is_none() && state.can_write(m) && writer_busy)
    };
    let mut ready_scopes: Vec<Option<u64>> = Vec::new();
    for q in &state.queued_inputs {
        if q.targets.iter().any(|t| member_ready(t, q.thread_root))
            && !ready_scopes.contains(&q.thread_root)
        {
            ready_scopes.push(q.thread_root);
        }
    }
    if ready_scopes.is_empty() {
        return false;
    }
    let mut kept = Vec::new();
    let mut committed = false;
    for q in std::mem::take(&mut state.queued_inputs) {
        if ready_scopes.contains(&q.thread_root) {
            let msg_id =
                state.push_message("you", "", &q.text, q.thread_root, q.also_in_main, false);
            state.set_msg_targets(msg_id, q.targets.clone());
            for t in q.targets {
                push_pending_coalesced(
                    state,
                    pending,
                    PendingTurn {
                        member: t,
                        thread_root: q.thread_root,
                        up_to_msg_id: msg_id,
                        auto_hops: 0,
                        also_main: q.thread_root.is_some() && q.also_in_main,
                        barrier_id: None,
                    },
                );
            }
            committed = true;
        } else {
            kept.push(q);
        }
    }
    state.queued_inputs = kept;
    committed
}

pub(super) fn wake_main_after_thread_parts(
    state: &ChannelState,
    running: &BTreeMap<String, RunningTurn>,
    pending: &mut VecDeque<PendingTurn>,
    root: u64,
) {
    let still_answering = running
        .values()
        .any(|r| r.also_main && r.thread_root == Some(root))
        || pending
            .iter()
            .any(|p| p.also_main && p.thread_root == Some(root));
    if still_answering {
        return;
    }
    let Some(up_to) = state
        .thread_replies(root)
        .iter()
        .filter(|m| m.also_in_main && !m.streaming)
        .map(|m| m.id)
        .max()
    else {
        return;
    };
    queue_main_turns_parts(state, pending, up_to);
}

pub(super) fn queue_main_turns_parts(
    state: &ChannelState,
    pending: &mut VecDeque<PendingTurn>,
    up_to_msg_id: u64,
) {
    for member in state.resolve_user_targets("") {
        push_pending_coalesced(
            state,
            pending,
            PendingTurn {
                member,
                thread_root: None,
                up_to_msg_id,
                auto_hops: 0,
                also_main: false,
                barrier_id: None,
            },
        );
    }
}

pub(super) fn start_turn_in(
    state: &mut ChannelState,
    running: &mut BTreeMap<String, RunningTurn>,
    pending: &mut VecDeque<PendingTurn>,
    turn: PendingTurn,
    always_allowed_tools: &HashMap<String, HashSet<String>>,
    live_policy: &LivePolicy,
    tx: Sender<(String, RunnerEvent)>,
) -> std::result::Result<(), String> {
    let Some(member) = state.members.get(&turn.member).cloned() else {
        if let Some(bid) = turn.barrier_id {
            settle_barrier_member(state, pending, bid, &turn.member, true);
        }
        return Ok(());
    };
    let is_thread = turn.thread_root.is_some();
    let can_write = !is_thread && state.can_write(&turn.member);
    let provider = match member.kind {
        crate::config::MemberKind::Claude => "claude",
        crate::config::MemberKind::Gemini => "gemini",
        crate::config::MemberKind::Chatgpt => "chatgpt",
    };
    let role_tag = if member.name == provider {
        if can_write {
            "✎".to_string()
        } else {
            String::new()
        }
    } else if can_write {
        format!("{provider} ✎")
    } else {
        provider.to_string()
    };
    let prompt = state.build_turn_prompt(&turn.member, turn.thread_root, turn.up_to_msg_id);
    if prompt.trim().is_empty() {
        if let Some(bid) = turn.barrier_id {
            settle_barrier_member(state, pending, bid, &turn.member, true);
        }
        return Ok(());
    }
    let (session_id, fork_session) = match turn.thread_root {
        Some(root) => {
            if let Some(tid) = state.thread_session(root, &member.name) {
                (Some(tid.to_string()), false)
            } else if member.kind == crate::config::MemberKind::Claude
                && let Some(main_sid) = member.session_id.clone()
            {
                (Some(main_sid), true)
            } else {
                (None, false)
            }
        }
        None => (member.session_id.clone(), false),
    };
    let fresh_prompt = if member.kind == crate::config::MemberKind::Chatgpt
        && session_id.is_some()
        && !prompt.starts_with('/')
    {
        let fp = state.build_turn_prompt_fresh(&turn.member, turn.thread_root, turn.up_to_msg_id);
        (!fp.trim().is_empty()).then_some(fp)
    } else {
        None
    };
    let also_main = is_thread && turn.also_main;
    let msg_id = state.push_message(
        member.name.clone(),
        role_tag,
        String::new(),
        turn.thread_root,
        also_main,
        true,
    );
    let cwd = (!state.cwd.trim().is_empty()).then(|| PathBuf::from(&state.cwd));
    let member_always = always_allowed_tools
        .get(&member.name)
        .cloned()
        .unwrap_or_default();
    let had_session = session_id.is_some();
    let spec = TurnSpec {
        channel_id: state.id.clone(),
        member: member.name.clone(),
        kind: member.kind,
        command: member.command,
        model: member.model,
        options: member.options,
        extra_args: member.extra_args,
        session_id,
        fork_session,
        can_write,
        permission_policy: state.permission_policy,
        live_policy: Some(live_policy.clone()),
        always_allowed_tools: member_always,
        prompt,
        fresh_prompt,
        thread_root: turn.thread_root,
        msg_id,
        auto_hops: turn.auto_hops,
        cwd,
    };
    let bypass_launched = can_write
        && matches!(
            state.permission_policy,
            PermissionPolicy::Yolo | PermissionPolicy::YoloAll
        );
    match runner::spawn_turn_tagged(spec, tx) {
        Ok(handle) => {
            if let Some(root) = turn.thread_root {
                state.mark_thread_pins_briefed(root, &turn.member);
            } else {
                state.mark_briefed(&turn.member, turn.up_to_msg_id);
            }
            running.insert(
                member.name,
                RunningTurn {
                    pid: handle.pid,
                    steer: handle.steer,
                    msg_id,
                    can_write,
                    bypass_launched,
                    tool: None,
                    thinking: false,
                    compacting: false,
                    had_session,
                    after_step: false,
                    started: Instant::now(),
                    thread_root: turn.thread_root,
                    also_main,
                    barrier_id: turn.barrier_id,
                },
            );
            Ok(())
        }
        Err(e) => {
            if let Some(m) = state.get_msg_mut(msg_id) {
                m.streaming = false;
                m.text = format!("[failed to start @{}: {e:#}]", member.name);
            }
            if let Some(bid) = turn.barrier_id {
                settle_barrier_member(state, pending, bid, &member.name, true);
            }
            Err(format!("Couldn't run @{}: {e:#}", member.name))
        }
    }
}

/// Pops the front turn and merges subsequent non-slash turns for the same
/// `(member, thread_root, barrier_id)` up to (but never across) any native `//`
/// command or intervening turn with a different `barrier_id`.
pub(super) fn pop_coalesced(
    state: &ChannelState,
    pending: &mut VecDeque<PendingTurn>,
) -> Option<PendingTurn> {
    let mut turn = pending.pop_front()?;
    if turn_is_native_slash(state, &turn) {
        return Some(turn);
    }
    let mut hit_boundary = false;
    pending.retain(|other| {
        if other.member == turn.member && other.thread_root == turn.thread_root {
            if hit_boundary
                || other.barrier_id != turn.barrier_id
                || turn_is_native_slash(state, other)
            {
                hit_boundary = true;
                true
            } else {
                turn.up_to_msg_id = turn.up_to_msg_id.max(other.up_to_msg_id);
                turn.auto_hops = turn.auto_hops.min(other.auto_hops);
                turn.also_main |= other.also_main;
                false
            }
        } else {
            true
        }
    });
    Some(turn)
}

impl ChannelApp {
    #[cfg(test)]
    pub(super) fn wake_main_after_thread(&mut self, root: u64) {
        wake_main_after_thread_parts(&self.state, &self.running, &mut self.pending, root);
    }

    pub(super) fn queue_main_turns(&mut self, up_to_msg_id: u64) {
        queue_main_turns_parts(&self.state, &mut self.pending, up_to_msg_id);
    }

    pub(super) fn active_writer_busy_for_cwd(&self, cwd: &str) -> bool {
        if self.running.values().any(|r| r.can_write)
            && canonical_cwd_str(&self.state.effective_cwd()) == canonical_cwd_str(cwd)
        {
            return true;
        }
        self.bg_writer_for_cwd(cwd).is_some()
    }

    /// Background channel + member holding the same-repo writer lock for `cwd`,
    /// as `(channel display name, member)`.
    pub(super) fn bg_writer_for_cwd(&self, cwd: &str) -> Option<(&str, &str)> {
        let target = canonical_cwd_str(cwd);
        self.bg_channels.values().find_map(|slot| {
            let (member, _) = slot.running.iter().find(|(_, r)| r.can_write)?;
            (canonical_cwd_str(&slot.state.effective_cwd()) == target)
                .then(|| (slot.state.display_name(), member.as_str()))
        })
    }

    /// `waiting on #chan (@member ✎)` when another channel's writer holds the
    /// lock on this channel's repo.
    pub(super) fn cross_writer_wait_label(&self) -> Option<String> {
        self.bg_writer_for_cwd(&self.state.effective_cwd())
            .map(|(ch, member)| format!("waiting on #{ch} (@{member} ✎)"))
    }

    pub(super) fn member_busy_for_scope(&self, member: &str, thread_root: Option<u64>) -> bool {
        if self.running.contains_key(member) {
            return true;
        }
        if thread_root.is_none()
            && self.state.can_write(member)
            && self.active_writer_busy_for_cwd(&self.state.effective_cwd())
        {
            return true;
        }
        false
    }

    pub(super) fn pump_all_queues(&mut self) {
        self.pump_queue();
        let bg_ids: Vec<String> = self.bg_channels.keys().cloned().collect();
        for cid in bg_ids {
            self.pump_bg_queue(&cid);
        }
    }

    pub(super) fn pump_queue(&mut self) {
        if self.state.queued_inputs.is_empty() && self.pending.is_empty() {
            return;
        }
        let cwd = self.state.effective_cwd();
        let writer_busy = self.active_writer_busy_for_cwd(&cwd);
        if flush_ready_queued_inputs(
            &mut self.state,
            &self.running,
            &mut self.pending,
            writer_busy,
        ) {
            self.save();
        }
        let mut deferred = VecDeque::new();
        while let Some(turn) = pop_coalesced(&self.state, &mut self.pending) {
            if !self
                .state
                .members
                .get(&turn.member)
                .is_some_and(|m| m.enabled)
            {
                if let Some(bid) = turn.barrier_id {
                    settle_barrier_member(
                        &mut self.state,
                        &mut self.pending,
                        bid,
                        &turn.member,
                        false,
                    );
                    self.save();
                }
                continue;
            }
            let can_write = turn.thread_root.is_none() && self.state.can_write(&turn.member);
            // Serialize same-member turns and enforce cross-channel same-repo writer safety.
            if self.running.contains_key(&turn.member)
                || (can_write && self.active_writer_busy_for_cwd(&cwd))
            {
                push_pending_coalesced(&self.state, &mut deferred, turn);
                continue;
            }
            self.start_turn(turn);
        }
        self.pending = deferred;
    }

    pub(super) fn pump_bg_queue(&mut self, cid: &str) {
        let Some(cwd) = self.bg_channels.get(cid).and_then(|s| {
            (!s.state.queued_inputs.is_empty() || !s.pending.is_empty())
                .then(|| s.state.effective_cwd())
        }) else {
            return;
        };
        let writer_busy = self.active_writer_busy_for_cwd(&cwd);
        let mut to_start = Vec::new();
        let mut snapshot = None;
        if let Some(slot) = self.bg_channels.get_mut(cid) {
            if flush_ready_queued_inputs(
                &mut slot.state,
                &slot.running,
                &mut slot.pending,
                writer_busy,
            ) {
                snapshot = Some(slot.state.clone());
            }
            let mut deferred = VecDeque::new();
            let mut local_writer_started = false;
            while let Some(turn) = pop_coalesced(&slot.state, &mut slot.pending) {
                if !slot
                    .state
                    .members
                    .get(&turn.member)
                    .is_some_and(|m| m.enabled)
                {
                    if let Some(bid) = turn.barrier_id {
                        settle_barrier_member(
                            &mut slot.state,
                            &mut slot.pending,
                            bid,
                            &turn.member,
                            false,
                        );
                        snapshot = Some(slot.state.clone());
                    }
                    continue;
                }
                let can_write = turn.thread_root.is_none() && slot.state.can_write(&turn.member);
                if slot.running.contains_key(&turn.member)
                    || (can_write && (writer_busy || local_writer_started))
                {
                    push_pending_coalesced(&slot.state, &mut deferred, turn);
                    continue;
                }
                if can_write {
                    local_writer_started = true;
                }
                to_start.push(turn);
            }
            slot.pending = deferred;
        }
        if let Some(st) = snapshot {
            self.save_channel_state(&st);
        }
        for turn in to_start {
            let tx = self.bg_tx.clone();
            let mut err_note = None;
            let mut post_save = None;
            if let Some(slot) = self.bg_channels.get_mut(cid) {
                if let Err(e) = start_turn_in(
                    &mut slot.state,
                    &mut slot.running,
                    &mut slot.pending,
                    turn,
                    &slot.always_allowed_tools,
                    &slot.live_policy,
                    tx,
                ) {
                    err_note = Some(e);
                }
                post_save = Some(slot.state.clone());
            }
            if let Some(st) = post_save {
                self.save_channel_state(&st);
            }
            if let Some(e) = err_note {
                self.say(e);
            }
        }
    }

    pub(super) fn start_turn(&mut self, turn: PendingTurn) {
        let tx = self.bg_tx.clone();
        if let Err(e) = start_turn_in(
            &mut self.state,
            &mut self.running,
            &mut self.pending,
            turn,
            &self.always_allowed_tools,
            &self.live_policy,
            tx,
        ) {
            self.say(e);
        }
        self.save();
    }

    pub(super) fn post_thread_outcome(&mut self, root_id: u64) {
        let latest = self
            .state
            .thread_replies(root_id)
            .into_iter()
            .rev()
            .find(|m| {
                m.author != "you"
                    && m.author != "system"
                    && !m.streaming
                    && !m.text.trim().is_empty()
            })
            .cloned();
        let Some(reply) = latest else {
            return self.say("No agent answer in this thread to post yet");
        };
        let clean_role = reply.role_tag.trim();
        let posted_tag = if clean_role.is_empty() {
            "posted from thread".to_string()
        } else {
            format!("posted from thread · {clean_role}")
        };
        let posted = self.state.push_message(
            reply.author.clone(),
            posted_tag,
            reply.text,
            None,
            false,
            false,
        );
        if let Some(m) = self.state.get_msg_mut(posted) {
            m.posted_from = Some(root_id);
        }
        self.save();
        self.say(format!(
            "Posted @{}'s thread answer to #tangent",
            reply.author
        ));
        self.queue_main_turns(posted);
        self.pump_queue();
    }

    /// Assigns unique 1-key shortcuts for each currently running agent in the
    /// `Esc` stop picker (reserving `'a'` for "stop all").
    pub(super) fn stop_picker_choices(&self) -> Vec<(char, String)> {
        let mut used = vec!['a', 'q'];
        let mut out = Vec::new();
        for name in self.running.keys() {
            let mut key = name
                .chars()
                .map(|c| c.to_ascii_lowercase())
                .find(|c| c.is_ascii_alphabetic() && !used.contains(c));
            if key.is_none() {
                key = ('1'..='9').find(|c| !used.contains(c));
            }
            let k = key.unwrap_or('1');
            used.push(k);
            out.push((k, name.clone()));
        }
        out
    }

    pub(super) fn on_key_stop_picker(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.stop_picker = false;
            self.cancel_running();
            return;
        }
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') => {
                self.stop_picker = false;
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                self.stop_picker = false;
                self.cancel_running();
            }
            KeyCode::Char(c) => {
                let lc = c.to_ascii_lowercase();
                let choices = self.stop_picker_choices();
                if let Some((_, name)) = choices.into_iter().find(|(ch, _)| *ch == lc) {
                    self.stop_picker = false;
                    self.cancel_member(&name);
                }
            }
            _ => {}
        }
    }

    pub(super) fn cancel_member_with_tag(&mut self, member: &str, tag: &str) -> bool {
        let mut stopped = false;
        let mut kept_perms = VecDeque::new();
        while let Some(req) = self.perm_queue.pop_front() {
            if req.member == member {
                let _ = req.reply.send(PermissionDecision::Deny);
            } else {
                kept_perms.push_back(req);
            }
        }
        self.perm_queue = kept_perms;

        let mut kept_qs = VecDeque::new();
        let mut dropped_front_q = false;
        let mut first = true;
        while let Some(qreq) = self.question_queue.pop_front() {
            if qreq.member == member {
                let _ = qreq.reply.send(QuestionReply::Dismiss);
                if first {
                    dropped_front_q = true;
                }
            } else {
                kept_qs.push_back(qreq);
            }
            first = false;
        }
        self.question_queue = kept_qs;
        if dropped_front_q {
            self.question_ui.reset_all();
        }

        let mut cancelled_barriers: Vec<u64> = Vec::new();
        if let Some(r) = self.running.remove(member) {
            stopped = true;
            if let Some(bid) = r.barrier_id {
                cancelled_barriers.push(bid);
            }
            if r.pid != 0 {
                unsafe {
                    libc::kill(r.pid as i32, libc::SIGTERM);
                }
            }
            if let Some(m) = self.state.get_msg_mut(r.msg_id) {
                m.streaming = false;
                if m.text.trim().is_empty() {
                    m.text = tag.into();
                } else {
                    m.text.push('\n');
                    m.text.push_str(tag);
                }
            }
        }
        let before = self.pending.len();
        self.pending.retain(|p| {
            if p.member == member {
                if let Some(bid) = p.barrier_id
                    && !cancelled_barriers.contains(&bid)
                {
                    cancelled_barriers.push(bid);
                }
                false
            } else {
                true
            }
        });
        if self.pending.len() != before {
            stopped = true;
        }
        // Settle every coordination barrier this stopped member belonged to so
        // if it was the last pending reviewer, the synthesizer still wakes up
        // with whatever findings already arrived!
        for bid in cancelled_barriers {
            settle_barrier_member(&mut self.state, &mut self.pending, bid, member, true);
        }
        if self.running.len() < 2 {
            self.stop_picker = false;
        }
        stopped
    }

    pub(super) fn cancel_member(&mut self, member: &str) -> bool {
        if self.cancel_member_with_tag(member, "[cancelled]") {
            self.save();
            self.pump_all_queues();
            self.say(format!("Stopped @{member}"));
            true
        } else {
            false
        }
    }

    pub(super) fn cancel_running(&mut self) {
        self.stop_picker = false;
        self.deny_all_permissions();
        self.dismiss_all_questions();
        for (_, r) in std::mem::take(&mut self.running) {
            if r.pid != 0 {
                unsafe {
                    libc::kill(r.pid as i32, libc::SIGTERM);
                }
            }
            if let Some(m) = self.state.get_msg_mut(r.msg_id) {
                m.streaming = false;
                if m.text.trim().is_empty() {
                    m.text = "[cancelled]".into();
                } else {
                    m.text.push_str("\n[cancelled]");
                }
            }
        }
        self.pending.clear();
        self.state.barriers.clear();
        self.save();
        self.say("Cancelled running turns");
    }
}
