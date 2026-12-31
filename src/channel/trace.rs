//! Thinking and tool-step trace rendering, including the stage accordion.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StepKind {
    Read,
    Search,
    List,
    Edit,
    Write,
    Run,
    Plan,
    Agent,
    Other,
}

impl StepKind {
    pub(super) fn is_explore(self) -> bool {
        matches!(self, Self::Read | Self::Search | Self::List)
    }
}

/// Maps raw Claude / Antigravity tool names into crisp, human-readable action
/// verbs (`Ran`, `Edited`, `Read`, `Searched`, `Wrote`, `Plan`, etc.).
pub(super) fn tool_verb(name: &str, done: bool) -> (String, StepKind) {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "read_file" | "read" | "view_file" | "view_file_outline" | "view_code_item"
        | "read_terminal" => (if done { "Read" } else { "Reading" }.into(), StepKind::Read),
        "grep_search" | "grep" | "search_web" | "websearch" | "webfetch" | "read_url_content" => (
            if done { "Searched" } else { "Searching" }.into(),
            StepKind::Search,
        ),
        "find_by_name" | "glob" | "list_dir" | "ls" => (
            if done { "Listed" } else { "Listing" }.into(),
            StepKind::List,
        ),
        "edit_file"
        | "edit"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "notebookedit" => (
            if done { "Edited" } else { "Editing" }.into(),
            StepKind::Edit,
        ),
        "write_file" | "write" | "write_to_file" => (
            if done { "Wrote" } else { "Writing" }.into(),
            StepKind::Write,
        ),
        "run_command" | "bash" | "command_status" | "send_command_input" => {
            (if done { "Ran" } else { "Running" }.into(), StepKind::Run)
        }
        "update_steps" | "todowrite" | "taskcreate" | "taskupdate" => (
            if done { "Plan" } else { "Updating plan" }.into(),
            StepKind::Plan,
        ),
        "invoke_subagent" | "agent" | "task" => (
            if done { "Ran agent" } else { "Running agent" }.into(),
            StepKind::Agent,
        ),
        "run_workflow" => (
            if done {
                "Ran workflow"
            } else {
                "Running workflow"
            }
            .into(),
            StepKind::Agent,
        ),
        "compact" => (
            if done { "Compacted" } else { "Compacting" }.into(),
            StepKind::Plan,
        ),
        "send_message" => (
            if done {
                "Messaged agent"
            } else {
                "Messaging agent"
            }
            .into(),
            StepKind::Agent,
        ),
        _ => (name.to_string(), StepKind::Other),
    }
}

pub(super) fn short_step_target(summary: &str) -> String {
    let s = summary.trim();
    if s.contains('/') && !s.contains(' ') {
        s.rsplit('/').next().unwrap_or(s).to_string()
    } else {
        truncate_chars(s, 24)
    }
}

/// Renders a consecutive run of 2+ read/search/list calls as a single compact
/// `Explored` / `Exploring` line (e.g. `✓ Explored 3 files, 1 search (mod.rs, runner.rs)`).
pub(super) fn render_explore_group(
    group: &[&ToolCall],
    _spin: &str,
    width: usize,
    indent: &str,
    accent: Color,
    out: &mut Vec<Line<'static>>,
) {
    let body_w = width.saturating_sub(indent.width()).max(1);
    let any_running = group.iter().any(|t| !t.done);
    let any_error = group.iter().any(|t| t.done && t.is_error);
    let (mut reads, mut searches, mut lists) = (0usize, 0usize, 0usize);
    let mut targets: Vec<String> = Vec::new();
    let mut total_ms: u64 = 0;

    for t in group {
        match tool_verb(&t.name, t.done).1 {
            StepKind::Read => reads += 1,
            StepKind::Search => searches += 1,
            StepKind::List => lists += 1,
            _ => {}
        }
        if !t.summary.is_empty() {
            let short = short_step_target(&t.summary);
            if !short.is_empty() && !targets.contains(&short) {
                targets.push(short);
            }
        }
        if let Some(ms) = t.duration_ms {
            total_ms = total_ms.saturating_add(ms);
        }
    }

    let mut counts = Vec::new();
    if reads > 0 {
        counts.push(if reads == 1 {
            "1 file".into()
        } else {
            format!("{reads} files")
        });
    }
    if searches > 0 {
        counts.push(if searches == 1 {
            "1 search".into()
        } else {
            format!("{searches} searches")
        });
    }
    if lists > 0 {
        counts.push(if lists == 1 {
            "1 list".into()
        } else {
            format!("{lists} lists")
        });
    }
    let detail = counts.join(", ");

    let mut spans: Vec<Span<'static>> = Vec::new();
    if any_running {
        spans.push(Span::styled("▸ ", Style::default().fg(accent)));
        spans.push(Span::styled(
            "Exploring".to_string(),
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ));
    } else if any_error {
        spans.push(Span::styled("✗ ", Style::default().fg(Color::Red)));
        spans.push(Span::styled(
            "Explored".to_string(),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled("✓ ", Style::default().fg(Color::Green)));
        spans.push(Span::styled(
            "Explored".to_string(),
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ));
    }
    if !detail.is_empty() {
        spans.push(Span::styled(
            format!(" {detail}"),
            Style::default().fg(Color::Gray),
        ));
    }
    if !targets.is_empty() {
        let shown: Vec<&str> = targets.iter().take(3).map(String::as_str).collect();
        let extra = if targets.len() > 3 {
            format!(", +{}", targets.len() - 3)
        } else {
            String::new()
        };
        let preview = truncate_chars(&format!("{}{extra}", shown.join(", ")), 42);
        spans.push(Span::styled(
            format!(" ({preview})"),
            Style::default().fg(Color::DarkGray),
        ));
    }
    if !any_running && total_ms >= 50 {
        spans.push(Span::styled(
            format!(" · {}", fmt_dur_ms(total_ms)),
            Style::default().fg(Color::DarkGray),
        ));
    }
    let runs = spans
        .into_iter()
        .map(|s| (s.content.into_owned(), s.style))
        .collect();
    out.extend(wrap_styled_spans(runs, body_w, indent));
}

/// Renders one tool call step (`⠋ Running cargo test` → `✓ Ran cargo test · 1.2s`,
/// `✓ Edited src/main.rs · +10/-2 lines`, `✓ Read Cargo.toml`, or `✓ Plan 2/4`),
/// optionally showing indented input parameters (`▸`) and multi-line output (`⎿`)
/// when `expanded` is true (`Ctrl-O` / `/trace`).
pub(super) fn render_one_tool_step(
    t: &ToolCall,
    expanded: bool,
    _spin: &str,
    width: usize,
    indent: &str,
    accent: Color,
    out: &mut Vec<Line<'static>>,
) {
    let max_summary = width.saturating_sub(20).clamp(18, 64);
    let body_w = width.saturating_sub(indent.width()).max(1);
    let (verb, kind) = tool_verb(&t.name, t.done);
    let mut spans: Vec<Span<'static>> = Vec::new();
    if !t.done {
        spans.push(Span::styled("▸ ", Style::default().fg(accent)));
        spans.push(Span::styled(
            verb,
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ));
    } else if t.is_error {
        spans.push(Span::styled("✗ ", Style::default().fg(Color::Red)));
        spans.push(Span::styled(
            verb,
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled("✓ ", Style::default().fg(Color::Green)));
        spans.push(Span::styled(
            verb,
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ));
    }
    if !t.summary.is_empty() {
        let s = truncate_chars(&t.summary, max_summary);
        let formatted = if kind == StepKind::Other {
            format!("({s})")
        } else {
            format!(" {s}")
        };
        spans.push(Span::styled(formatted, Style::default().fg(Color::Gray)));
    }
    if !t.children.is_empty() {
        let n = t.children.len();
        let label = if n == 1 {
            "1 step".to_string()
        } else {
            format!("{n} steps")
        };
        spans.push(Span::styled(
            format!(" · {label}"),
            Style::default().fg(Color::DarkGray),
        ));
    }
    if t.done {
        if !expanded
            && kind != StepKind::Plan
            && let Some(raw_out) = &t.output
            && let Some(first) = raw_out.lines().find(|l| !l.trim().is_empty())
        {
            let short = truncate_chars(first.trim(), 42);
            spans.push(Span::styled(
                format!(" · {short}"),
                Style::default().fg(Color::DarkGray),
            ));
        }
        if let Some(ms) = t.duration_ms
            && ms >= 50
        {
            spans.push(Span::styled(
                format!(" · {}", fmt_dur_ms(ms)),
                Style::default().fg(Color::DarkGray),
            ));
        }
    }
    let runs = spans
        .into_iter()
        .map(|s| (s.content.into_owned(), s.style))
        .collect();
    out.extend(wrap_styled_spans(runs, body_w, indent));

    // Render nested subagent tool calls (`Agent` / `invoke_subagent`):
    // - While running in compact mode, surface the latest active child step live.
    // - When expanded (`Ctrl-O` / clicked trace pill), show the full child tree.
    if !t.children.is_empty() {
        let show_children: Vec<(usize, &ToolCall)> = if expanded {
            t.children.iter().enumerate().collect()
        } else if !t.done {
            t.children
                .iter()
                .enumerate()
                .rev()
                .find(|(_, c)| !c.done)
                .or_else(|| t.children.iter().enumerate().next_back())
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };
        let total_shown = show_children.len();
        for (pos, (_, child)) in show_children.into_iter().enumerate() {
            let branch = if pos + 1 == total_shown {
                "  └─ "
            } else {
                "  ├─ "
            };
            let (cverb, ckind) = tool_verb(&child.name, child.done);
            let (icon, icon_color) = if !child.done {
                ("▸ ", accent)
            } else if child.is_error {
                ("✗ ", Color::Red)
            } else {
                ("✓ ", Color::Green)
            };
            let mut cspans = vec![
                (branch.to_string(), Style::default().fg(Color::DarkGray)),
                (icon.to_string(), Style::default().fg(icon_color)),
                (
                    cverb,
                    Style::default().fg(if child.done && !child.is_error {
                        Color::Gray
                    } else {
                        icon_color
                    }),
                ),
            ];
            if !child.summary.is_empty() {
                let s = truncate_chars(&child.summary, max_summary.saturating_sub(6).max(12));
                let formatted = if ckind == StepKind::Other {
                    format!("({s})")
                } else {
                    format!(" {s}")
                };
                cspans.push((formatted, Style::default().fg(Color::DarkGray)));
            }
            out.extend(wrap_styled_spans(cspans, body_w, indent));
        }
    }

    // Render Plan / checklist items (`update_steps`, `TodoWrite`) directly so
    // progress checklists show up cleanly just like in the native agent UI.
    if kind == StepKind::Plan
        && let Some(raw_in) = &t.input
    {
        let item_w = width.saturating_sub(indent.width() + 4).max(10);
        for line in raw_in.lines().take(12) {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("✓ ") {
                for w in wrap_text(rest, item_w) {
                    out.push(Line::from(vec![
                        Span::styled(format!("{indent}  ✓ "), Style::default().fg(Color::Green)),
                        Span::styled(w, Style::default().fg(Color::DarkGray)),
                    ]));
                }
            } else if let Some(rest) = trimmed.strip_prefix("◉ ") {
                for w in wrap_text(rest, item_w) {
                    out.push(Line::from(vec![
                        Span::styled(format!("{indent}  ◉ "), Style::default().fg(accent)),
                        Span::styled(
                            w,
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }
            } else if let Some(rest) = trimmed.strip_prefix("✗ ") {
                for w in wrap_text(rest, item_w) {
                    out.push(Line::from(vec![
                        Span::styled(format!("{indent}  ✗ "), Style::default().fg(Color::Red)),
                        Span::styled(w, Style::default().fg(Color::Red)),
                    ]));
                }
            } else if let Some(rest) = trimmed
                .strip_prefix("○ ")
                .or_else(|| trimmed.strip_prefix("– "))
            {
                for w in wrap_text(rest, item_w) {
                    out.push(Line::from(vec![
                        Span::styled(
                            format!("{indent}  ○ "),
                            Style::default().fg(Color::DarkGray),
                        ),
                        Span::styled(w, Style::default().fg(Color::DarkGray)),
                    ]));
                }
            }
        }
        return;
    }

    if expanded {
        if let Some(raw_in) = &t.input {
            let in_lines: Vec<&str> = raw_in.lines().collect();
            let shown = in_lines.len().min(16);
            let in_w = width
                .saturating_sub(indent.width() + "  ▸ ".width())
                .max(10);
            let in_style = Style::default().fg(Color::Indexed(110));
            for line in &in_lines[..shown] {
                for wrapped in wrap_text(line, in_w) {
                    out.push(Line::from(Span::styled(
                        format!("{indent}  ▸ {wrapped}"),
                        in_style,
                    )));
                }
            }
            if in_lines.len() > shown {
                out.push(Line::from(Span::styled(
                    format!("{indent}  ▸ … (+{} more lines)", in_lines.len() - shown),
                    Style::default().fg(Color::DarkGray),
                )));
            }
        }
        if let Some(raw_out) = &t.output {
            let content_lines: Vec<&str> = raw_out.lines().collect();
            let shown = content_lines.len().min(24);
            let out_w = width
                .saturating_sub(indent.width() + "  ⎿ ".width())
                .max(10);
            for line in &content_lines[..shown] {
                for wrapped in wrap_text(line, out_w) {
                    out.push(Line::from(Span::styled(
                        format!("{indent}  ⎿ {wrapped}"),
                        Style::default().fg(Color::DarkGray),
                    )));
                }
            }
            if content_lines.len() > shown {
                out.push(Line::from(Span::styled(
                    format!(
                        "{indent}  ⎿ … (+{} more lines)",
                        content_lines.len() - shown
                    ),
                    Style::default().fg(Color::DarkGray),
                )));
            }
        }
    }
}

pub(super) struct AccordionStage<'a> {
    pub(super) id: Option<String>,
    pub(super) title: String,
    pub(super) status: PlanStatus,
    pub(super) children: Vec<&'a TraceStep>,
}

/// Claude numbers tasks per session, so a resumed session's first `TaskCreate`
/// may be #11. Creates whose id wasn't captured from their result are numbered
/// here; this offset lines that numbering up with the `TaskUpdate` ids, taking
/// the lowest updated id as the first created task (or, if the updates span
/// more ids than were created, the highest as the last).
fn task_id_offset(steps: &[TraceStep]) -> usize {
    let mut created = 0;
    let (mut lo, mut hi) = (usize::MAX, 0);
    for step in steps {
        let TraceStep::Plan {
            replace: false,
            entries,
        } = step
        else {
            continue;
        };
        for e in entries {
            match e.id.as_deref() {
                None if !e.title.is_empty() => created += 1,
                Some(id) => {
                    if let Ok(n) = id.parse::<usize>() {
                        lo = lo.min(n);
                        hi = hi.max(n);
                    }
                }
                None => {}
            }
        }
    }
    if created == 0 || hi <= created {
        return 0;
    }
    lo.saturating_sub(1).max(hi - created)
}

/// Groups chronological trace steps into `(preamble, stages, postamble)` when
/// the agent emitted any stage checklist (`agy` `update_steps` / ACP `plan`, or
/// `claude` `TodoWrite` / `TaskCreate`+`TaskUpdate`). Returns `None` for turns
/// without a checklist so they keep the flat trace layout.
pub(super) fn build_stage_accordion<'a>(
    steps: &'a [TraceStep],
) -> Option<(
    Vec<&'a TraceStep>,
    Vec<AccordionStage<'a>>,
    Vec<&'a TraceStep>,
)> {
    let has_plan = steps.iter().any(|s| match s {
        TraceStep::Plan { entries, .. } => !entries.is_empty(),
        TraceStep::Tool(_) | TraceStep::Thinking { .. } | TraceStep::Note { .. } => false,
    });
    if !has_plan {
        return None;
    }

    let mut preamble: Vec<&'a TraceStep> = Vec::new();
    let mut stages: Vec<AccordionStage<'a>> = Vec::new();
    let mut postamble: Vec<&'a TraceStep> = Vec::new();
    let mut active_idx: Option<usize> = None;
    let mut seen_plan = false;
    let mut next_auto_id = 1 + task_id_offset(steps);

    for step in steps {
        let plan_update: Option<(bool, Vec<PlanEntry>)> = match step {
            TraceStep::Plan { replace, entries } if !entries.is_empty() => {
                Some((*replace, entries.clone()))
            }
            _ => None,
        };
        if let Some((replace, entries)) = plan_update {
            seen_plan = true;
            if replace {
                let mut old: Vec<Option<AccordionStage<'a>>> =
                    stages.into_iter().map(Some).collect();
                let mut next: Vec<AccordionStage<'a>> = Vec::with_capacity(entries.len());
                let mut newly_active: Option<usize> = None;
                for entry in entries {
                    let matched_pos = old.iter().position(|slot| {
                        let Some(s) = slot else {
                            return false;
                        };
                        if let (Some(a), Some(b)) = (&s.id, &entry.id)
                            && a == b
                        {
                            return true;
                        }
                        s.title.eq_ignore_ascii_case(&entry.title)
                    });
                    let (children, was_active) = if let Some(p) = matched_pos {
                        let prev = old[p].take().unwrap();
                        (prev.children, prev.status == PlanStatus::InProgress)
                    } else {
                        (Vec::new(), false)
                    };
                    if entry.status == PlanStatus::InProgress
                        && !was_active
                        && newly_active.is_none()
                    {
                        newly_active = Some(next.len());
                    }
                    next.push(AccordionStage {
                        id: entry.id,
                        title: entry.title,
                        status: entry.status,
                        children,
                    });
                }
                // Preserve any children from renamed/removed stages so nothing is lost.
                for (old_i, slot) in old.into_iter().enumerate() {
                    if let Some(prev) = slot
                        && !prev.children.is_empty()
                    {
                        if let Some(target) = next.get_mut(old_i) {
                            let mut merged = prev.children;
                            merged.append(&mut target.children);
                            target.children = merged;
                        } else {
                            preamble.extend(prev.children);
                        }
                    }
                }
                stages = next;
                active_idx = newly_active.or_else(|| {
                    stages
                        .iter()
                        .position(|s| s.status == PlanStatus::InProgress)
                });
            } else {
                for entry in entries {
                    if let Some(ref tid) = entry.id {
                        let found = stages
                            .iter()
                            .position(|s| s.id.as_deref() == Some(tid.as_str()))
                            .or_else(|| {
                                tid.parse::<usize>()
                                    .ok()
                                    .and_then(|n| n.checked_sub(1))
                                    .filter(|&i| i < stages.len())
                            });
                        if let Some(i) = found {
                            stages[i].status = entry.status;
                            if !entry.title.is_empty() {
                                stages[i].title = entry.title;
                            }
                            if entry.status == PlanStatus::InProgress {
                                active_idx = Some(i);
                            } else if active_idx == Some(i) {
                                active_idx = stages
                                    .iter()
                                    .position(|s| s.status == PlanStatus::InProgress);
                            }
                        } else if !entry.title.is_empty() {
                            let idx = stages.len();
                            let is_active = entry.status == PlanStatus::InProgress;
                            stages.push(AccordionStage {
                                id: Some(tid.clone()),
                                title: entry.title,
                                status: entry.status,
                                children: Vec::new(),
                            });
                            if is_active {
                                active_idx = Some(idx);
                            }
                        }
                    } else if !entry.title.is_empty() {
                        let id = next_auto_id.to_string();
                        next_auto_id += 1;
                        let idx = stages.len();
                        let is_active = entry.status == PlanStatus::InProgress;
                        stages.push(AccordionStage {
                            id: Some(id),
                            title: entry.title,
                            status: entry.status,
                            children: Vec::new(),
                        });
                        if is_active {
                            active_idx = Some(idx);
                        }
                    }
                }
            }
            continue;
        }

        if !seen_plan {
            preamble.push(step);
        } else if let Some(i) = active_idx {
            stages[i].children.push(step);
        } else if let Some(next_pending) =
            stages.iter().position(|s| s.status == PlanStatus::Pending)
        {
            // Steps arriving between two stages belong to the upcoming stage
            // rather than leaking above the checklist into `preamble`.
            stages[next_pending].children.push(step);
        } else {
            postamble.push(step);
        }
    }

    Some((preamble, stages, postamble))
}

pub(super) fn summarize_stage_children(children: &[&TraceStep]) -> String {
    let mut tools = 0usize;
    let mut thoughts = 0usize;
    let mut thought_tokens = 0u64;
    let mut total_ms = 0u64;
    for step in children {
        match step {
            TraceStep::Tool(t) => {
                tools += 1;
                if let Some(ms) = t.duration_ms {
                    total_ms = total_ms.saturating_add(ms);
                }
            }
            TraceStep::Thinking { text, tokens } => {
                if !text.trim().is_empty() || *tokens > 0 {
                    thoughts += 1;
                    thought_tokens = thought_tokens.saturating_add(*tokens);
                }
            }
            TraceStep::Plan { .. } | TraceStep::Note { .. } => {}
        }
    }
    let mut parts = Vec::new();
    if tools > 0 {
        parts.push(if tools == 1 {
            "1 step".to_string()
        } else {
            format!("{tools} steps")
        });
    } else if thoughts > 0 {
        if thought_tokens > 0 {
            parts.push(format!("thought ~{thought_tokens} tok"));
        } else {
            parts.push("thought".to_string());
        }
    }
    if total_ms >= 50 {
        parts.push(fmt_dur_ms(total_ms));
    }
    parts.join(" · ")
}

/// Renders a flat slice of trace steps, optionally capping to `▸ N earlier`
/// plus the last `max_items` logical items when `!expanded` so active turns
/// never push the timeline down.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_flat_trace_capped(
    steps: &[&TraceStep],
    expanded: bool,
    streaming: bool,
    spin: &str,
    width: usize,
    indent: &str,
    accent: Color,
    max_items: Option<usize>,
    out: &mut Vec<Line<'static>>,
) {
    let body_w = width.saturating_sub(indent.width()).max(1);
    let child_indent = format!("{indent}  ");
    let thought_head_style = Style::default()
        .fg(Color::Gray)
        .add_modifier(Modifier::ITALIC);
    let thought_body_style = Style::default()
        .fg(Color::DarkGray)
        .add_modifier(Modifier::ITALIC);

    // Collect logical display ranges so capping (`▸ N earlier`) drops whole
    // items and never leaves orphaned `under_thought` indentation behind.
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut scan = 0;
    while scan < steps.len() {
        let is_last = scan + 1 == steps.len();
        let active = streaming && is_last;
        match steps[scan] {
            TraceStep::Thinking { text, tokens } => {
                if !text.trim().is_empty() || *tokens > 0 || active {
                    ranges.push(scan..scan + 1);
                }
                scan += 1;
            }
            TraceStep::Tool(t) => {
                if !expanded && tool_verb(&t.name, t.done).1.is_explore() {
                    let start = scan;
                    while scan < steps.len() {
                        if let TraceStep::Tool(gt) = steps[scan]
                            && tool_verb(&gt.name, gt.done).1.is_explore()
                        {
                            scan += 1;
                        } else {
                            break;
                        }
                    }
                    ranges.push(start..scan);
                } else {
                    ranges.push(scan..scan + 1);
                    scan += 1;
                }
            }
            TraceStep::Plan { .. } => {
                scan += 1;
            }
            TraceStep::Note { text } => {
                if !text.trim().is_empty() && (expanded || active) {
                    ranges.push(scan..scan + 1);
                }
                scan += 1;
            }
        }
    }

    let visible_ranges = if !expanded
        && let Some(cap) = max_items
        && ranges.len() > cap
    {
        let earlier = ranges.len() - cap;
        out.push(Line::from(Span::styled(
            format!("{indent}▸ {earlier} earlier"),
            Style::default().fg(Color::DarkGray),
        )));
        &ranges[earlier..]
    } else {
        &ranges[..]
    };

    let mut under_thought = false;
    for (ri, range) in visible_ranges.iter().enumerate() {
        let is_last = ri + 1 == visible_ranges.len();
        let active = streaming && is_last;
        let idx = range.start;
        match steps[idx] {
            TraceStep::Thinking { text, tokens } => {
                let trimmed = text.trim();
                if trimmed.is_empty() && *tokens == 0 {
                    if active {
                        under_thought = true;
                        let mut spans = Vec::new();
                        if !indent.is_empty() {
                            spans.push(Span::styled(
                                indent.to_string(),
                                Style::default().fg(Color::DarkGray),
                            ));
                        }
                        spans.push(Span::styled("▸ ", Style::default().fg(accent)));
                        spans.push(Span::styled("thinking…", thought_head_style));
                        out.push(Line::from(spans));
                    }
                    continue;
                }
                under_thought = true;
                let tok_suffix = if *tokens > 0 {
                    format!(" (~{tokens} tok)")
                } else {
                    String::new()
                };
                if !expanded {
                    let prefix = "💭 ";
                    let preview = if !trimmed.is_empty() {
                        let pick = if active {
                            trimmed.lines().rev().find(|l| !l.trim().is_empty())
                        } else {
                            trimmed.lines().find(|l| !l.trim().is_empty())
                        };
                        let line = pick.unwrap_or(trimmed).trim();
                        let avail = body_w
                            .saturating_sub(prefix.width() + tok_suffix.width())
                            .max(12);
                        format!("{}{}", truncate_chars(line, avail), tok_suffix)
                    } else if active {
                        format!("thinking{tok_suffix}")
                    } else {
                        format!("thought{tok_suffix}")
                    };
                    let mut spans = Vec::new();
                    if !indent.is_empty() {
                        spans.push(Span::styled(
                            indent.to_string(),
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    spans.push(Span::styled(
                        format!("{prefix}{preview}"),
                        thought_head_style,
                    ));
                    out.push(Line::from(spans));
                } else {
                    let verb = if active { "thinking" } else { "thought" };
                    let head = if trimmed.is_empty() {
                        format!("{verb} (redacted by model{tok_suffix})")
                    } else {
                        format!("{verb}{tok_suffix}")
                    };
                    let mut spans = Vec::new();
                    if !indent.is_empty() {
                        spans.push(Span::styled(
                            indent.to_string(),
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    spans.push(Span::styled(format!("💭 {head}"), thought_head_style));
                    out.push(Line::from(spans));
                    if !trimmed.is_empty() {
                        let line_w = width
                            .saturating_sub(indent.width() + "  │ ".width())
                            .max(10);
                        for raw in trimmed.lines() {
                            for wrapped in wrap_text(raw, line_w) {
                                out.push(Line::from(vec![
                                    Span::styled(
                                        format!("{indent}  │ "),
                                        Style::default().fg(Color::DarkGray),
                                    ),
                                    Span::styled(wrapped, thought_body_style),
                                ]));
                            }
                        }
                    }
                }
            }
            TraceStep::Tool(t) => {
                let tool_indent = if under_thought {
                    child_indent.as_str()
                } else {
                    indent
                };
                if range.len() >= 2 {
                    let group: Vec<&ToolCall> = steps[range.clone()]
                        .iter()
                        .filter_map(|s| match s {
                            TraceStep::Tool(gt) => Some(gt),
                            _ => None,
                        })
                        .collect();
                    render_explore_group(&group, spin, width, tool_indent, accent, out);
                } else {
                    render_one_tool_step(t, expanded, spin, width, tool_indent, accent, out);
                }
            }
            TraceStep::Plan { .. } => {}
            TraceStep::Note { text } => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    let note_indent = if under_thought {
                        child_indent.as_str()
                    } else {
                        indent
                    };
                    if expanded {
                        let avail = width.saturating_sub(note_indent.width() + 2).max(12);
                        for (li, line) in trimmed.lines().enumerate() {
                            let prefix = if li == 0 { "· " } else { "  " };
                            for w in wrap_text(line.trim(), avail) {
                                out.push(Line::from(Span::styled(
                                    format!("{note_indent}{prefix}{w}"),
                                    Style::default()
                                        .fg(Color::DarkGray)
                                        .add_modifier(Modifier::ITALIC),
                                )));
                            }
                        }
                    } else if active {
                        let first = trimmed
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or(trimmed)
                            .trim();
                        let avail = width.saturating_sub(note_indent.width() + 3).max(12);
                        out.push(Line::from(Span::styled(
                            format!("{note_indent}· {}", truncate_chars(first, avail)),
                            Style::default()
                                .fg(Color::DarkGray)
                                .add_modifier(Modifier::ITALIC),
                        )));
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_flat_trace_slice(
    steps: &[&TraceStep],
    expanded: bool,
    streaming: bool,
    spin: &str,
    width: usize,
    indent: &str,
    accent: Color,
    out: &mut Vec<Line<'static>>,
) {
    render_flat_trace_capped(
        steps,
        expanded,
        streaming,
        spin,
        width,
        indent,
        accent,
        (!expanded && streaming).then_some(3),
        out,
    );
}

/// Renders the chronological trace of intermediate steps (`TraceStep::Thinking`,
/// `TraceStep::Tool`, and `TraceStep::Plan`). When an agent emits multi-step
/// stages (`agy` `update_steps` / ACP `plan`, or `claude` `TodoWrite` /
/// `TaskCreate`+`TaskUpdate`), renders a unified stage accordion where the
/// active stage (`◉`) auto-expands with its live thoughts & tool calls and
/// completed stages (`✓`) auto-collapse to a single line (`Ctrl-O` / `/trace`
/// expands all stages in full). Falls back to a flat trace when no stages exist.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_trace_lines(
    steps: &[TraceStep],
    expanded: bool,
    streaming: bool,
    spin: &str,
    width: usize,
    indent: &str,
    accent: Color,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();

    if let Some((preamble, stages, postamble)) = build_stage_accordion(steps) {
        // Fold completed turns into a single crisp summary line unless expanded (Ctrl-O).
        if !expanded && !streaming {
            let all_steps: Vec<&TraceStep> = steps.iter().collect();
            let summary = summarize_stage_children(&all_steps);
            let done_cnt = stages
                .iter()
                .filter(|s| s.status == PlanStatus::Done)
                .count();
            let any_failed = stages.iter().any(|s| s.status == PlanStatus::Failed);
            let (icon, icon_color) = if any_failed {
                ("✗ ", Color::Red)
            } else {
                ("✓ ", Color::Green)
            };
            let mut label = format!("{done_cnt}/{} stages", stages.len());
            if !summary.is_empty() {
                label.push_str(&format!(" · ▸ {summary}"));
            }
            out.push(Line::from(vec![
                Span::styled(format!("{indent}{icon}"), Style::default().fg(icon_color)),
                Span::styled(label, Style::default().fg(Color::DarkGray)),
            ]));
            return out;
        }
        let stage_indent = format!("{indent}  ");
        let stage_child_indent = format!("{indent}  │ ");
        if !preamble.is_empty() {
            render_flat_trace_capped(
                &preamble,
                expanded,
                false,
                spin,
                width,
                &stage_indent,
                accent,
                (!expanded).then_some(2),
                &mut out,
            );
        }
        let body_w = width.saturating_sub(stage_indent.width()).max(1);
        for stage in &stages {
            let is_active = stage.status == PlanStatus::InProgress;
            let has_children = !stage.children.is_empty();
            let show_children =
                has_children && (expanded || is_active || stage.status == PlanStatus::Failed);
            let mut spans: Vec<Span<'static>> = Vec::new();
            match stage.status {
                PlanStatus::Done => {
                    spans.push(Span::styled("✓ ", Style::default().fg(Color::Green)));
                    let title_style = if show_children {
                        Style::default().fg(Color::White)
                    } else {
                        Style::default().fg(Color::Gray)
                    };
                    spans.push(Span::styled(stage.title.clone(), title_style));
                }
                PlanStatus::InProgress => {
                    spans.push(Span::styled("◉ ", Style::default().fg(accent)));
                    spans.push(Span::styled(
                        stage.title.clone(),
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                PlanStatus::Failed => {
                    spans.push(Span::styled("✗ ", Style::default().fg(Color::Red)));
                    spans.push(Span::styled(
                        stage.title.clone(),
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ));
                }
                PlanStatus::Skipped => {
                    spans.push(Span::styled("– ", Style::default().fg(Color::DarkGray)));
                    spans.push(Span::styled(
                        stage.title.clone(),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
                PlanStatus::Pending => {
                    spans.push(Span::styled("○ ", Style::default().fg(Color::DarkGray)));
                    spans.push(Span::styled(
                        stage.title.clone(),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
            }
            if !show_children && has_children {
                let summary = summarize_stage_children(&stage.children);
                if !summary.is_empty() {
                    spans.push(Span::styled(
                        format!(" · ▸ {summary}"),
                        Style::default().fg(Color::DarkGray),
                    ));
                }
            }
            let runs = spans
                .into_iter()
                .map(|s| (s.content.into_owned(), s.style))
                .collect();
            out.extend(wrap_styled_spans(runs, body_w, &stage_indent));

            if show_children {
                render_flat_trace_capped(
                    &stage.children,
                    expanded,
                    streaming && is_active,
                    spin,
                    width,
                    &stage_child_indent,
                    accent,
                    (!expanded).then_some(3),
                    &mut out,
                );
            }
        }
        if !postamble.is_empty() {
            render_flat_trace_capped(
                &postamble,
                expanded,
                streaming,
                spin,
                width,
                &stage_indent,
                accent,
                (!expanded).then_some(3),
                &mut out,
            );
        }
        return out;
    }

    let refs: Vec<&TraceStep> = steps.iter().collect();
    if !expanded && !streaming {
        let summary = summarize_stage_children(&refs);
        if !summary.is_empty() {
            let any_err = refs
                .iter()
                .any(|s| matches!(s, TraceStep::Tool(t) if t.is_error));
            let (icon, col) = if any_err {
                ("✗ ", Color::Red)
            } else {
                ("▸ ", Color::DarkGray)
            };
            out.push(Line::from(vec![
                Span::styled(format!("{indent}{icon}"), Style::default().fg(col)),
                Span::styled(summary, Style::default().fg(Color::DarkGray)),
            ]));
            return out;
        }
    }
    render_flat_trace_slice(
        &refs, expanded, streaming, spin, width, indent, accent, &mut out,
    );
    out
}
