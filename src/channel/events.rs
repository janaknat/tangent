//! Applying runner events to channel state, including paused handoffs.

use super::*;

#[derive(Default)]
pub(super) struct EventOutcome {
    pub(super) save_now: bool,
    pub(super) stream_dirty: bool,
    pub(super) finished: bool,
    pub(super) finished_info: Option<(String, String)>,
    pub(super) permission: Option<PermissionRequest>,
    pub(super) question: Option<QuestionRequest>,
    pub(super) finished_error: Option<(String, String)>,
    pub(super) paused_handoff: Option<PausedHandoff>,
    pub(super) pump: bool,
}

pub(super) const HANDOFF_CONTINUE: &str = "Continue";

pub(super) const HANDOFF_ONE_MORE: &str = "One more hop";

pub(super) const HANDOFF_STOP: &str = "Stop here";

pub(super) fn mention_list(names: &[String]) -> String {
    names
        .iter()
        .map(|m| format!("@{m}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Persistent prompt for a handoff paused at `max_auto_hops`.
pub(super) fn handoff_question(h: PausedHandoff) -> QuestionRequest {
    let who = mention_list(&h.targets);
    let opt = |label: &str, description: String| QuestionOption {
        label: label.into(),
        description,
    };
    QuestionRequest {
        member: h.from.clone(),
        thread_root: h.thread_root,
        questions: vec![QuestionItem {
            header: "Handoff".into(),
            question: format!(
                "@{} is handing off to {who}, but this chain hit the {}-hop limit. Continue?",
                h.from, h.max_auto_hops
            ),
            options: vec![
                opt(
                    HANDOFF_CONTINUE,
                    format!("Hand off with a fresh budget of {} hops", h.max_auto_hops),
                ),
                opt(
                    HANDOFF_ONE_MORE,
                    format!("Let {who} take one turn, then ask again"),
                ),
                opt(HANDOFF_STOP, "Drop the handoff · o: reply instead".into()),
            ],
            multi_select: false,
        }],
        reply: mpsc::channel().0,
        handoff: Some(h),
    }
}

/// Applies the user's answer to a paused-handoff question to that channel.
/// A custom (`o: other`) answer is posted as the user's reply and routed to
/// its @mentions, else to the paused targets. Returns true if turns queued.
pub(super) fn apply_handoff_reply(
    state: &mut ChannelState,
    pending: &mut VecDeque<PendingTurn>,
    h: &PausedHandoff,
    reply: &QuestionReply,
) -> bool {
    let QuestionReply::Answers(answers) = reply else {
        return false;
    };
    let Some(answer) = answers.values().next().map(|a| a.trim()) else {
        return false;
    };
    let (targets, up_to_msg_id, auto_hops) = match answer {
        HANDOFF_STOP | "" => return false,
        HANDOFF_CONTINUE => (h.targets.clone(), h.up_to_msg_id, 0),
        // At the cap: the targets run once, and any further handoff asks again.
        HANDOFF_ONE_MORE => (h.targets.clone(), h.up_to_msg_id, h.max_auto_hops),
        text => {
            let mut targets = state.resolve_mentions(text, None);
            if targets.is_empty() {
                targets = h.targets.clone();
            }
            let id = state.push_message("you", "", text, h.thread_root, h.also_main, false);
            state.set_msg_targets(id, targets.clone());
            (targets, id, 0)
        }
    };
    let active_targets: Vec<String> = targets
        .into_iter()
        .filter(|m| state.members.get(m).is_some_and(|st| st.enabled))
        .collect();
    if active_targets.is_empty() {
        return false;
    }
    let barrier_id = if answer == HANDOFF_CONTINUE && active_targets.len() >= 2 {
        let bid = state.alloc_barrier_id();
        state.barriers.push(CoordinationBarrier {
            id: bid,
            label: "Handoff".into(),
            synthesizer: Some(h.from.clone()),
            expected: active_targets.clone(),
            completed: Vec::new(),
            failed: Vec::new(),
            auto_hops: 0,
            thread_root: h.thread_root,
            synthesis_note: None,
        });
        Some(bid)
    } else {
        None
    };
    for member in active_targets {
        push_pending_coalesced(
            state,
            pending,
            PendingTurn {
                member,
                thread_root: h.thread_root,
                up_to_msg_id,
                auto_hops,
                also_main: h.also_main,
                barrier_id,
            },
        );
    }
    true
}

/// Settles one member's outcome (`failed = true` on error, cancellation, or
/// failed launch) for coordination barrier `barrier_id`.
///
/// - While other expected members are still running, returns the barrier's
///   synthesizer (if any) in `held_synthesizers` so premature mentions back to
///   it are suppressed.
/// - Once all expected members have completed or failed, removes the barrier
///   and wakes the synthesizer (posting a `tangent (coordinator)` trigger) or
///   posts a system completion note.
pub(super) fn settle_barrier_member(
    state: &mut ChannelState,
    pending: &mut VecDeque<PendingTurn>,
    barrier_id: u64,
    member: &str,
    failed: bool,
) -> HashSet<String> {
    let mut held_synthesizers = HashSet::new();
    let mut completed_barrier: Option<CoordinationBarrier> = None;
    state.barriers.retain_mut(|b| {
        if b.id != barrier_id || !b.expected.iter().any(|e| e == member) {
            return true;
        }
        let already =
            b.completed.iter().any(|x| x == member) || b.failed.iter().any(|x| x == member);
        if !already {
            if failed {
                b.failed.push(member.to_string());
            } else {
                b.completed.push(member.to_string());
            }
        }
        if b.completed.len() + b.failed.len() >= b.expected.len() {
            completed_barrier = Some(b.clone());
            false
        } else {
            if let Some(synth) = &b.synthesizer {
                held_synthesizers.insert(synth.clone());
            }
            true
        }
    });

    if let Some(b) = completed_barrier {
        let status_parts: Vec<String> = b
            .expected
            .iter()
            .map(|m| {
                if b.failed.iter().any(|f| f == m) {
                    format!("@{m} ✗")
                } else {
                    format!("@{m} ✓")
                }
            })
            .collect();
        let status_str = status_parts.join(", ");
        if let Some(synth) = b.synthesizer
            && state.members.get(&synth).is_some_and(|m| m.enabled)
            && !b.completed.is_empty()
        {
            let note = b.synthesis_note.unwrap_or_else(|| {
                format!("All requested agents finished ({status_str}) — please synthesize.")
            });
            let trigger_id = state.push_message(
                "tangent",
                "coordinator",
                format!("@{synth} [{}: {status_str}] {note}", b.label),
                b.thread_root,
                false,
                false,
            );
            state.set_msg_targets(trigger_id, vec![synth.clone()]);
            push_pending_coalesced(
                state,
                pending,
                PendingTurn {
                    member: synth,
                    thread_root: b.thread_root,
                    up_to_msg_id: trigger_id,
                    auto_hops: b.auto_hops,
                    also_main: false,
                    barrier_id: None,
                },
            );
        } else {
            state.push_message(
                "system",
                "",
                format!("{} finished: {status_str}", b.label),
                b.thread_root,
                false,
                false,
            );
        }
    }
    held_synthesizers
}

pub(super) fn handoff_outcome_note(
    h: &PausedHandoff,
    queued: bool,
    channel: Option<&str>,
) -> String {
    let who = mention_list(&h.targets);
    let in_ch = channel.map(|c| format!(" in #{c}")).unwrap_or_default();
    if queued {
        format!("Resumed @{}'s handoff to {who}{in_ch}", h.from)
    } else {
        format!("Stopped @{}'s handoff to {who}{in_ch}", h.from)
    }
}

/// Moves any interim prose emitted prior to a tool call, thinking block, or
/// plan update out of `m.text` into `m.steps` as a `TraceStep::Note` so
/// mid-turn status commentary folds inside the stage accordion instead of
/// pushing the main timeline down.
pub(super) fn fold_interim_text_to_note(m: &mut Message) {
    if !m.streaming {
        return;
    }
    let trimmed = m.text.trim();
    if trimmed.is_empty() {
        m.text.clear();
        return;
    }
    let note = trimmed.to_string();
    m.text.clear();
    m.steps.push(TraceStep::Note { text: note });
}

pub(super) fn apply_runner_event(
    state: &mut ChannelState,
    running: &mut BTreeMap<String, RunningTurn>,
    pending: &mut VecDeque<PendingTurn>,
    ev: RunnerEvent,
) -> EventOutcome {
    let mut out = EventOutcome::default();
    match ev {
        RunnerEvent::Session {
            member,
            thread_root,
            session_id,
        } => {
            // Ignore late session IDs from turns that were already cancelled or
            // removed (e.g. `/remove` followed by `/add --fresh`).
            if running
                .get(&member)
                .is_some_and(|r| r.thread_root == thread_root)
            {
                if let Some(root) = thread_root {
                    state.set_thread_session(root, &member, session_id);
                } else if let Some(m) = state.members.get_mut(&member) {
                    m.session_id = Some(session_id);
                }
                out.save_now = true;
            }
        }
        RunnerEvent::ContextUsage {
            member,
            thread_root,
            used,
            limit,
        } => {
            if thread_root.is_none()
                && let Some(m) = state.members.get_mut(&member)
            {
                m.context_used = used;
                m.context_limit = limit;
            }
        }
        RunnerEvent::Compacting {
            member,
            msg_id,
            active,
            summary,
        } => {
            if let Some(r) = running.get_mut(&member) {
                r.compacting = active;
                if active {
                    r.after_step = true;
                }
            }
            if let Some(m) = state.get_msg_mut(msg_id) {
                let label = match &summary {
                    Some(s) if !s.is_empty() => format!("context ({s})"),
                    _ => "context".to_string(),
                };
                let existing_open = m.steps.iter_mut().rev().find_map(|step| match step {
                    TraceStep::Tool(t) if t.name == "compact" && !t.done => Some(t),
                    _ => None,
                });
                if let Some(tc) = existing_open {
                    tc.summary = label;
                    tc.done = !active;
                } else if !active
                    && let Some(TraceStep::Tool(last_done)) = m.steps.last_mut()
                    && last_done.name == "compact"
                    && last_done.done
                {
                    // Deduplicate consecutive completion signals (e.g. Codex
                    // `item/completed(contextCompaction)` + `thread/compacted`).
                    if summary.is_some() {
                        last_done.summary = label;
                    }
                } else {
                    fold_interim_text_to_note(m);
                    m.steps.push(TraceStep::Tool(ToolCall {
                        id: format!("compact-{}", m.steps.len()),
                        name: "compact".into(),
                        summary: label,
                        input: None,
                        output: None,
                        done: !active,
                        is_error: false,
                        duration_ms: None,
                        children: Vec::new(),
                    }));
                }
                state.bump_trace_rev();
            }
            // After compaction completes, reset this session's pin revision so
            // pinned decisions are re-injected on the agent's next turn.
            if !active {
                if let Some(root) = running.get(&member).and_then(|r| r.thread_root) {
                    state.thread_pins_rev.remove(&format!("{root}:{member}"));
                } else if let Some(m) = state.members.get_mut(&member) {
                    m.last_pins_rev = 0;
                }
            }
            out.save_now = !active;
            out.stream_dirty = active;
        }
        RunnerEvent::Chunk { msg_id, text } => {
            let author = state.get_msg(msg_id).map(|m| m.author.clone());
            let insert_break = author
                .as_ref()
                .and_then(|a| running.get(a))
                .is_some_and(|r| r.after_step);
            if let Some(m) = state.get_msg_mut(msg_id) {
                if insert_break
                    && !m.text.is_empty()
                    && !m.text.ends_with('\n')
                    && !text.is_empty()
                    && !text.starts_with('\n')
                {
                    m.text.push_str("\n\n");
                }
                m.text.push_str(&text);
            }
            if let Some(a) = author
                && let Some(r) = running.get_mut(&a)
            {
                r.thinking = false;
                if !text.is_empty() {
                    r.after_step = false;
                }
            }
            out.stream_dirty = true;
        }
        RunnerEvent::Thinking {
            member,
            msg_id,
            text,
            tokens,
        } => {
            if let Some(r) = running.get_mut(&member) {
                r.thinking = true;
                r.tool = None;
                r.after_step = true;
            }
            if let Some(m) = state.get_msg_mut(msg_id) {
                fold_interim_text_to_note(m);
                if let Some(TraceStep::Thinking {
                    text: cur,
                    tokens: cur_tok,
                }) = m.steps.last_mut()
                {
                    if let Some(t) = text {
                        cur.push_str(&t);
                    }
                    if let Some(tok) = tokens {
                        *cur_tok = (*cur_tok).max(tok);
                    }
                } else {
                    m.steps.push(TraceStep::Thinking {
                        text: text.unwrap_or_default(),
                        tokens: tokens.unwrap_or(0),
                    });
                }
                state.bump_trace_rev();
            }
            out.stream_dirty = true;
        }
        RunnerEvent::ToolStart {
            member,
            msg_id,
            id,
            parent_id,
            name,
            summary,
            input,
        } => {
            let mut active_label = name.clone();
            if let Some(m) = state.get_msg_mut(msg_id) {
                fold_interim_text_to_note(m);
                let attached_child = if let Some(pid) = parent_id.as_deref()
                    && let Some(TraceStep::Tool(parent)) = m
                        .steps
                        .iter_mut()
                        .find(|s| matches!(s, TraceStep::Tool(t) if t.id == pid))
                {
                    active_label = format!("{} → {name}", parent.name);
                    if let Some(existing) = (!id.is_empty())
                        .then(|| parent.children.iter_mut().find(|c| c.id == id))
                        .flatten()
                    {
                        if !name.is_empty() {
                            existing.name = name.clone();
                        }
                        if !summary.is_empty() {
                            existing.summary = summary.clone();
                        }
                        if input.is_some() {
                            existing.input = input.clone();
                        }
                    } else {
                        parent.children.push(ToolCall {
                            id: id.clone(),
                            name: name.clone(),
                            summary: summary.clone(),
                            input: input.clone(),
                            output: None,
                            done: false,
                            is_error: false,
                            duration_ms: None,
                            children: Vec::new(),
                        });
                    }
                    true
                } else {
                    false
                };
                if !attached_child {
                    if let Some(TraceStep::Tool(existing)) = (!id.is_empty())
                        .then(|| {
                            m.steps
                                .iter_mut()
                                .find(|s| matches!(s, TraceStep::Tool(t) if t.id == id))
                        })
                        .flatten()
                    {
                        if !name.is_empty() {
                            existing.name = name;
                        }
                        if !summary.is_empty() {
                            existing.summary = summary;
                        }
                        if input.is_some() {
                            existing.input = input;
                        }
                    } else {
                        m.steps.push(TraceStep::Tool(ToolCall {
                            id,
                            name,
                            summary,
                            input,
                            output: None,
                            done: false,
                            is_error: false,
                            duration_ms: None,
                            children: Vec::new(),
                        }));
                    }
                }
                state.bump_trace_rev();
            }
            if let Some(r) = running.get_mut(&member) {
                r.tool = Some(active_label);
                r.thinking = false;
                r.after_step = true;
            }
            out.stream_dirty = true;
        }
        RunnerEvent::ToolDone {
            member,
            msg_id,
            id,
            parent_id,
            name,
            summary,
            output,
            is_error,
            duration_ms,
        } => {
            let mut still_in_parent: Option<String> = None;
            if let Some(m) = state.get_msg_mut(msg_id) {
                let mut child_done = false;
                if let Some(pid) = parent_id.as_deref()
                    && let Some(TraceStep::Tool(parent)) = m
                        .steps
                        .iter_mut()
                        .find(|s| matches!(s, TraceStep::Tool(t) if t.id == pid))
                {
                    let existing = if !id.is_empty() {
                        parent.children.iter_mut().find(|c| c.id == id)
                    } else {
                        parent
                            .children
                            .iter_mut()
                            .rev()
                            .find(|c| !c.done && (name.is_empty() || c.name == name))
                    };
                    if let Some(c) = existing {
                        c.done = true;
                        c.is_error = is_error;
                        if !name.is_empty() && c.name.is_empty() {
                            c.name = name.clone();
                        }
                        if !summary.is_empty() {
                            c.summary = summary.clone();
                        }
                        if output.is_some() {
                            c.output = output.clone();
                        }
                        if duration_ms.is_some() {
                            c.duration_ms = duration_ms;
                        }
                    } else {
                        parent.children.push(ToolCall {
                            id: id.clone(),
                            name: if name.is_empty() {
                                "tool".into()
                            } else {
                                name.clone()
                            },
                            summary: summary.clone(),
                            input: None,
                            output: output.clone(),
                            done: true,
                            is_error,
                            duration_ms,
                            children: Vec::new(),
                        });
                    }
                    if !parent.done {
                        still_in_parent = Some(parent.name.clone());
                    }
                    child_done = true;
                }
                if !child_done {
                    let step_existing = if !id.is_empty() {
                        m.steps.iter_mut().find_map(|s| match s {
                            TraceStep::Tool(t) => {
                                if t.id == id {
                                    Some(t)
                                } else {
                                    t.children.iter_mut().find(|c| c.id == id)
                                }
                            }
                            _ => None,
                        })
                    } else {
                        m.steps.iter_mut().rev().find_map(|s| match s {
                            TraceStep::Tool(t)
                                if !t.done && (name.is_empty() || t.name == name) =>
                            {
                                Some(t)
                            }
                            _ => None,
                        })
                    };
                    if let Some(t) = step_existing {
                        t.done = true;
                        t.is_error = is_error;
                        if !name.is_empty() && t.name.is_empty() {
                            t.name = name;
                        }
                        if !summary.is_empty() {
                            t.summary = summary;
                        }
                        if output.is_some() {
                            t.output = output;
                        }
                        if duration_ms.is_some() {
                            t.duration_ms = duration_ms;
                        }
                        for c in &mut t.children {
                            c.done = true;
                        }
                    } else {
                        m.steps.push(TraceStep::Tool(ToolCall {
                            id,
                            name: if name.is_empty() { "tool".into() } else { name },
                            summary,
                            input: None,
                            output,
                            done: true,
                            is_error,
                            duration_ms,
                            children: Vec::new(),
                        }));
                    }
                }
                state.bump_trace_rev();
            }
            if let Some(r) = running.get_mut(&member) {
                r.tool = still_in_parent;
                r.after_step = true;
            }
            out.stream_dirty = true;
        }
        RunnerEvent::Plan {
            member,
            msg_id,
            replace,
            entries,
        } => {
            if let Some(r) = running.get_mut(&member) {
                r.thinking = false;
                r.tool = None;
                r.after_step = true;
            }
            if !entries.is_empty()
                && let Some(m) = state.get_msg_mut(msg_id)
            {
                fold_interim_text_to_note(m);
                let dup = replace
                    && matches!(
                        m.steps.last(),
                        Some(TraceStep::Plan { replace: true, entries: prev }) if *prev == entries
                    );
                if !dup {
                    m.steps.push(TraceStep::Plan { replace, entries });
                }
                state.bump_trace_rev();
            }
            out.stream_dirty = true;
        }
        RunnerEvent::PermissionRequest(req) => {
            out.permission = Some(req);
        }
        RunnerEvent::QuestionRequest(qreq) => {
            out.question = Some(qreq);
        }
        RunnerEvent::Notice { text } => {
            state.push_message("system", "", text, None, false, false);
            out.save_now = true;
        }
        RunnerEvent::OptionsReady {
            member,
            listing,
            error,
        } => {
            // Picker discovery (`listing: None`) is handled in `drain_runner`.
            if let Some(filter) = listing {
                let mut text = options_listing(state, &member, &filter);
                if let Some(e) = error {
                    text = format!("Couldn't read @{member}'s session options ({e})\n{text}");
                }
                state.push_message("system", "", text, None, false, false);
                out.save_now = true;
            }
        }
        RunnerEvent::Finished {
            member,
            msg_id,
            thread_root,
            auto_hops,
            session_id,
            final_text,
            stats,
            error,
        } => {
            let finished = if running.get(&member).is_some_and(|r| r.msg_id == msg_id) {
                running.remove(&member)
            } else {
                None
            };
            let woke_from_thread = finished.as_ref().is_some_and(|r| r.also_main);
            let had_session = finished.as_ref().is_some_and(|r| r.had_session);
            let finished_barrier_id = finished.as_ref().and_then(|r| r.barrier_id);
            // Claude reports `total_cost_usd` as a cumulative session total; convert
            // it to a per-turn delta so individual messages show their real turn cost.
            let mut stats = stats;
            if finished.is_some()
                && state
                    .members
                    .get(&member)
                    .is_some_and(|m| m.kind == MemberKind::Claude)
                && let Some(ref mut st) = stats
                && let Some(total) = st.cost_usd
            {
                let total_micros = (total.max(0.0) * 1_000_000.0).round() as u64;
                let prev = if let Some(root) = thread_root {
                    let key = format!("{root}:{member}");
                    state.thread_session_costs.insert(key, total_micros)
                } else if let Some(m) = state.members.get_mut(&member) {
                    m.last_session_cost_micros.replace(total_micros)
                } else {
                    None
                };
                let delta_micros = match prev {
                    Some(p) if total_micros >= p => Some(total_micros - p),
                    Some(_) => Some(total_micros),
                    None if !had_session => Some(total_micros),
                    None => None,
                };
                st.cost_usd = delta_micros.and_then(|d| (d > 0).then_some(d as f64 / 1_000_000.0));
            }
            if finished.is_some()
                && let Some(sid) = session_id
            {
                if let Some(root) = thread_root {
                    state.set_thread_session(root, &member, sid);
                } else if let Some(m) = state.members.get_mut(&member) {
                    m.session_id = Some(sid);
                }
            }
            let mut reply_text = String::new();
            if let Some(m) = state.get_msg_mut(msg_id) {
                let already_cancelled = !m.streaming && m.text.ends_with("[cancelled]");
                m.streaming = false;
                for step in &mut m.steps {
                    if let TraceStep::Tool(t) = step {
                        t.done = true;
                        for c in &mut t.children {
                            c.done = true;
                        }
                    }
                }
                m.steps.retain(|s| match s {
                    TraceStep::Thinking { text, tokens } => !text.trim().is_empty() || *tokens > 0,
                    TraceStep::Tool(_) => true,
                    TraceStep::Plan { entries, .. } => !entries.is_empty(),
                    TraceStep::Note { text } => !text.trim().is_empty(),
                });
                if stats.is_some() {
                    m.stats = stats;
                }
                if !already_cancelled {
                    if m.text.trim().is_empty() {
                        if let Some(err) = &error {
                            m.text = format!(
                                "[error: {err} · run /doctor to check CLI install & login]"
                            );
                        } else if let Some(ft) = &final_text {
                            m.text = ft.trim().to_string();
                        } else if let Some(pos) = m
                            .steps
                            .iter()
                            .rposition(|s| matches!(s, TraceStep::Note { .. }))
                            && let TraceStep::Note { text } = m.steps.remove(pos)
                        {
                            m.text = text;
                        }
                    } else if let Some(err) = &error {
                        m.text.push_str(&format!("\n[error: {err}]"));
                    }
                }
                m.text = m.text.trim().to_string();
                reply_text = m.text.clone();
                if !m.steps.is_empty() {
                    state.bump_trace_rev();
                }
                state.bump_filter_rev();
            }
            // Note: intentionally do NOT advance `m.last_seen_id = max(msg_id)` here!
            // `mark_briefed` already advances `last_seen_id` to `up_to_msg_id` when
            // the turn starts, and `build_turn_prompt` excludes this member's own
            // replies when resuming an existing session. Advancing to `msg_id` here
            // would skip any user/peer messages posted while this turn was queued.
            out.save_now = true;
            out.finished = true;
            let summary_snip = crate::util::quote(&reply_text, 64);
            if let Some(err) = &error {
                out.finished_error = Some((member.clone(), err.clone()));
            } else {
                out.finished_info = Some((member.clone(), summary_snip));
            }

            // Advance ONLY the coordination barrier this turn belonged to (by
            // barrier_id), so unrelated busy or cancelled turns never corrupt
            // an active review or assignment.
            let held_synthesizers = if let Some(bid) = finished_barrier_id {
                settle_barrier_member(state, pending, bid, &member, error.is_some())
            } else {
                HashSet::new()
            };

            if error.is_none() && !reply_text.is_empty() {
                let mentions: Vec<String> = state
                    .handoff_mentions(&reply_text, Some(&member))
                    .into_iter()
                    .filter(|t| !held_synthesizers.contains(t))
                    .collect();
                if !mentions.is_empty() {
                    if auto_hops < state.max_auto_hops {
                        let fanout_barrier_id = if mentions.len() >= 2 {
                            let bid = state.alloc_barrier_id();
                            state.barriers.push(CoordinationBarrier {
                                id: bid,
                                label: "Handoff".into(),
                                synthesizer: Some(member.clone()),
                                expected: mentions.clone(),
                                completed: Vec::new(),
                                failed: Vec::new(),
                                auto_hops: auto_hops.saturating_add(1),
                                thread_root,
                                synthesis_note: None,
                            });
                            Some(bid)
                        } else {
                            None
                        };
                        for target in mentions {
                            push_pending_coalesced(
                                state,
                                pending,
                                PendingTurn {
                                    member: target,
                                    thread_root,
                                    up_to_msg_id: msg_id,
                                    auto_hops: auto_hops + 1,
                                    also_main: woke_from_thread,
                                    barrier_id: fanout_barrier_id,
                                },
                            );
                        }
                    } else {
                        out.paused_handoff = Some(PausedHandoff {
                            from: member.clone(),
                            targets: mentions,
                            thread_root,
                            up_to_msg_id: msg_id,
                            also_main: woke_from_thread,
                            max_auto_hops: state.max_auto_hops,
                        });
                    }
                }
            }
            if woke_from_thread
                && error.is_none()
                && let Some(root) = thread_root
            {
                wake_main_after_thread_parts(state, running, pending, root);
            }
            out.pump = true;
        }
    }
    out
}

impl ChannelApp {
    pub(super) fn drain_runner(&mut self) -> bool {
        let mut changed = self.drain_persist_outcomes() | self.drain_usage_results();
        let mut events: Vec<(String, RunnerEvent)> = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            events.push((self.state.id.clone(), ev));
        }
        while let Ok(pair) = self.bg_rx.try_recv() {
            events.push(pair);
        }
        if events.is_empty() {
            return changed;
        }
        changed = true;
        let mut need_pump = false;
        let mut active_save_full = false;
        let mut active_stream_dirty = false;
        let mut bg_save_full: HashSet<String> = HashSet::new();
        let mut bg_stream_dirty: HashSet<String> = HashSet::new();

        for (cid, ev) in events {
            // The picker reads the global option caches, whatever the channel.
            if let RunnerEvent::OptionsReady {
                member,
                listing: None,
                error,
            } = ev
            {
                self.native_cmd_probing.remove(&member);
                self.effort.discovered(&member, error);
                continue;
            }
            if cid == self.state.id {
                let cname = self.state.display_name().to_string();
                let outcome =
                    apply_runner_event(&mut self.state, &mut self.running, &mut self.pending, ev);
                if let Some(req) = outcome.permission {
                    let who = req.member.clone();
                    let summary = format!("needs permission for {}", req.tool_name);
                    if !self.client_attached {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::NeedsAttention(summary.clone()),
                        );
                    }
                    // Alert on active-channel approvals too so switching tabs/windows
                    // never leaves an approval waiting silently (respects /dnd).
                    self.notify_user("permission", &cname, &who, &summary);
                    self.perm_queue.push_back(req);
                }
                if let Some(qreq) = outcome.question {
                    let who = qreq.member.clone();
                    if !self.client_attached {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::NeedsAttention("has a question".into()),
                        );
                    }
                    self.notify_user("question", &cname, &who, "has a question");
                    self.question_queue.push_back(qreq);
                }
                if let Some(h) = outcome.paused_handoff {
                    let who = h.from.clone();
                    if !self.client_attached {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::NeedsAttention("handoff paused at hop limit".into()),
                        );
                    }
                    self.notify_user("handoff", &cname, &who, "handoff paused at hop limit");
                    self.question_queue.push_back(handoff_question(h));
                }
                if outcome.finished {
                    if let Some((who, _)) = outcome
                        .finished_error
                        .as_ref()
                        .or(outcome.finished_info.as_ref())
                        && !self.agent_is_visible_in_view(who)
                    {
                        self.hidden_agent_unread.insert(who.clone());
                    }
                    if let Some((who, err)) = &outcome.finished_error
                        && !self.client_attached
                    {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::Error(crate::util::quote(err, 60)),
                        );
                        self.notify_user("error", &cname, who, &crate::util::quote(err, 60));
                    } else if let Some((who, snip)) = &outcome.finished_info
                        && !self.client_attached
                    {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::Finished(snip.clone()),
                        );
                        self.notify_user("done", &cname, who, snip);
                    }
                    if self.client_attached && self.away_summary.is_none() {
                        self.state.mark_read();
                    }
                }
                if outcome.save_now {
                    active_save_full = true;
                } else if outcome.stream_dirty {
                    active_stream_dirty = true;
                }
                if outcome.pump {
                    need_pump = true;
                }
            } else if let Some(slot) = self.bg_channels.get_mut(&cid) {
                let outcome =
                    apply_runner_event(&mut slot.state, &mut slot.running, &mut slot.pending, ev);
                if outcome.finished && outcome.finished_error.is_none() {
                    slot.last_done = Some(Instant::now());
                }
                let cname = slot.state.display_name().to_string();
                if outcome.save_now {
                    bg_save_full.insert(cid.clone());
                } else if outcome.stream_dirty {
                    bg_stream_dirty.insert(cid.clone());
                }
                if let Some(req) = outcome.permission {
                    let who = req.member.clone();
                    let summary = format!("needs permission for {}", req.tool_name);
                    if !self.client_attached {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::NeedsAttention(summary.clone()),
                        );
                    }
                    self.notify_user("permission", &cname, &who, &summary);
                    self.push_dispatch(cid.clone(), cname.clone(), DispatchKind::Permission(req));
                }
                if let Some(qreq) = outcome.question {
                    let who = qreq.member.clone();
                    if !self.client_attached {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::NeedsAttention("has a question".into()),
                        );
                    }
                    self.notify_user("question", &cname, &who, "has a question");
                    self.push_dispatch(cid.clone(), cname.clone(), DispatchKind::Question(qreq));
                }
                if let Some(h) = outcome.paused_handoff {
                    let who = h.from.clone();
                    if !self.client_attached {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::NeedsAttention("handoff paused at hop limit".into()),
                        );
                    }
                    self.notify_user("handoff", &cname, &who, "handoff paused at hop limit");
                    self.push_dispatch(
                        cid.clone(),
                        cname.clone(),
                        DispatchKind::Question(handoff_question(h)),
                    );
                }
                if let Some((member, summary)) = outcome.finished_error {
                    if !self.client_attached {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            member.clone(),
                            AwayKind::Error(crate::util::quote(&summary, 60)),
                        );
                    }
                    self.notify_user("error", &cname, &member, &crate::util::quote(&summary, 60));
                    self.push_dispatch(cid.clone(), cname, DispatchKind::Error { member, summary });
                } else if let Some((who, snip)) = outcome.finished_info {
                    if !self.client_attached {
                        self.record_away_event(
                            cid.clone(),
                            cname.clone(),
                            who.clone(),
                            AwayKind::Finished(snip.clone()),
                        );
                    }
                    self.notify_user("done", &cname, &who, &snip);
                }
                if outcome.pump {
                    need_pump = true;
                }
            }
        }
        // Coalesce persistence to at most one write per channel per batch, with
        // independent 2-second checkpoint timers and 30-second background full-trace
        // flushes per channel so long turns stay crash-resilient without UI stalls.
        let now_inst = Instant::now();
        let active_id = self.state.id.clone();
        if active_save_full {
            self.save();
            self.last_stream_save_by_channel
                .insert(active_id.clone(), now_inst);
            self.last_trace_save_by_channel.insert(active_id, now_inst);
        } else if active_stream_dirty
            && self
                .last_stream_save_by_channel
                .get(&active_id)
                .is_none_or(|t| now_inst.duration_since(*t) >= STREAM_SAVE_EVERY)
        {
            let last_trace = *self
                .last_trace_save_by_channel
                .entry(active_id.clone())
                .or_insert(now_inst);
            if now_inst.duration_since(last_trace) >= STREAM_TRACE_SAVE_EVERY {
                self.save();
                self.last_trace_save_by_channel
                    .insert(active_id.clone(), now_inst);
            } else {
                self.save_checkpoint();
            }
            self.last_stream_save_by_channel.insert(active_id, now_inst);
        }
        for cid in &bg_save_full {
            bg_stream_dirty.remove(cid);
            if let Some(st) = self.bg_channels.get(cid).map(|s| s.state.clone()) {
                self.save_channel_state(&st);
                self.last_stream_save_by_channel
                    .insert(cid.clone(), now_inst);
                self.last_trace_save_by_channel
                    .insert(cid.clone(), now_inst);
            }
        }
        for cid in &bg_stream_dirty {
            let due = self
                .last_stream_save_by_channel
                .get(cid)
                .is_none_or(|t| now_inst.duration_since(*t) >= STREAM_SAVE_EVERY);
            if due && let Some(st) = self.bg_channels.get(cid).map(|s| s.state.clone()) {
                let last_trace = *self
                    .last_trace_save_by_channel
                    .entry(cid.clone())
                    .or_insert(now_inst);
                if now_inst.duration_since(last_trace) >= STREAM_TRACE_SAVE_EVERY {
                    self.save_channel_state(&st);
                    self.last_trace_save_by_channel
                        .insert(cid.clone(), now_inst);
                } else {
                    self.save_channel_checkpoint(&st);
                }
                self.last_stream_save_by_channel
                    .insert(cid.clone(), now_inst);
            }
        }
        if need_pump {
            self.pump_all_queues();
        }
        changed
    }
}
