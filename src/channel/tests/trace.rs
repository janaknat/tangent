use super::*;

#[test]
fn trace_renders_live_thinking_and_expands_full_steps_with_inputs() {
    let steps = vec![
        TraceStep::Thinking {
            text: "First line of thought.\nSecond detailed line.".into(),
            tokens: 145,
        },
        TraceStep::Tool(ToolCall {
            id: "t1".into(),
            name: "Read".into(),
            summary: "src/main.rs".into(),
            input: Some("file_path: src/main.rs\nlimit: 20".into()),
            output: Some("fn main() {}\n// ok".into()),
            done: true,
            is_error: false,
            duration_ms: Some(120),
            children: Vec::new(),
        }),
    ];
    // Live compact view shows a single thought preview + token count and hides raw input/output lines.
    let compact: Vec<String> = render_trace_lines(&steps, false, true, "⠋", 80, "", Color::Yellow)
        .iter()
        .map(row_text)
        .collect();
    let compact_joined = compact.join("\n");
    assert!(
        compact[0].starts_with("💭 First line of thought."),
        "{compact_joined}"
    );
    assert!(compact_joined.contains("~145 tok"), "{compact_joined}");
    assert!(
        compact[1].starts_with("  ✓ Read"),
        "tools following a thinking header should be indented: {compact_joined}"
    );
    assert!(
        !compact_joined.contains("Second detailed line."),
        "{compact_joined}"
    );
    assert!(!compact_joined.contains("▸ file_path"), "{compact_joined}");

    // Finished compact view folds into a single summary line.
    let finished: Vec<String> =
        render_trace_lines(&steps, false, false, "⠋", 80, "", Color::Yellow)
            .iter()
            .map(row_text)
            .collect();
    assert_eq!(
        finished.len(),
        1,
        "finished trace folds to 1 line: {finished:?}"
    );
    assert!(finished[0].contains("1 step"), "{}", finished[0]);

    // Expanded view (Ctrl-O / /trace) shows every thought line, full tool inputs, and outputs.
    let full: Vec<String> = render_trace_lines(&steps, true, false, "⠋", 80, "", Color::Yellow)
        .iter()
        .map(row_text)
        .collect();
    let full_joined = full.join("\n");
    assert!(
        full_joined.contains("First line of thought."),
        "{full_joined}"
    );
    assert!(
        full_joined.contains("Second detailed line."),
        "{full_joined}"
    );
    assert!(
        full.iter().any(|l| l.starts_with("  ✓ Read")),
        "expanded tool step stays indented under thinking header: {full_joined}"
    );
    assert!(
        full_joined.contains("▸ file_path: src/main.rs"),
        "{full_joined}"
    );
    assert!(full_joined.contains("▸ limit: 20"), "{full_joined}");
    assert!(full_joined.contains("⎿ fn main() {}"), "{full_joined}");
}

#[test]
fn steps_render_human_verbs_explore_groups_and_plans() {
    let steps = vec![
        TraceStep::Tool(ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            summary: "src/channel/mod.rs".into(),
            input: Some("Path: src/channel/mod.rs".into()),
            output: None,
            done: true,
            is_error: false,
            duration_ms: Some(100),
            children: Vec::new(),
        }),
        TraceStep::Tool(ToolCall {
            id: "2".into(),
            name: "grep_search".into(),
            summary: "TraceStep".into(),
            input: Some("Query: TraceStep".into()),
            output: None,
            done: true,
            is_error: false,
            duration_ms: Some(150),
            children: Vec::new(),
        }),
        TraceStep::Tool(ToolCall {
            id: "3".into(),
            name: "edit_file".into(),
            summary: "src/channel/mod.rs".into(),
            input: Some("Path: src/channel/mod.rs".into()),
            output: Some("+12/-2 lines".into()),
            done: true,
            is_error: false,
            duration_ms: Some(80),
            children: Vec::new(),
        }),
        TraceStep::Tool(ToolCall {
            id: "4".into(),
            name: "run_command".into(),
            summary: "cargo test".into(),
            input: Some("CommandLine: cargo test".into()),
            output: Some("ok".into()),
            done: true,
            is_error: false,
            duration_ms: Some(1200),
            children: Vec::new(),
        }),
        TraceStep::Plan {
            replace: true,
            entries: vec![
                PlanEntry {
                    id: None,
                    title: "Edit code".into(),
                    status: PlanStatus::Done,
                },
                PlanEntry {
                    id: None,
                    title: "Run tests".into(),
                    status: PlanStatus::InProgress,
                },
            ],
        },
    ];
    // Live compact view groups consecutive read/grep into `Explored`, shows `Edited`, `Ran`, and stage checklist.
    let compact: String = render_trace_lines(&steps, false, true, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        compact.contains("▸ 1 earlier") || compact.contains("✓ Explored 1 file, 1 search"),
        "{compact}"
    );
    assert!(compact.contains("✓ Edited src/channel/mod.rs"), "{compact}");
    assert!(compact.contains("✓ Ran cargo test"), "{compact}");
    assert!(compact.contains("✓ Edit code"), "{compact}");
    assert!(compact.contains("◉ Run tests"), "{compact}");

    // Finished compact view folds all stages & steps into one crisp summary line.
    let finished: Vec<String> = render_trace_lines(&steps, false, false, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect();
    assert_eq!(
        finished.len(),
        1,
        "finished multi-stage turn folds to 1 line: {finished:?}"
    );
    assert!(finished[0].contains("1/2 stages"), "{}", finished[0]);

    // Expanded view ungroups `Explored` into individual `Read` and `Searched` steps.
    let full: String = render_trace_lines(&steps, true, false, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(full.contains("✓ Read src/channel/mod.rs"), "{full}");
    assert!(full.contains("✓ Searched TraceStep"), "{full}");
    assert!(full.contains("▸ CommandLine: cargo test"), "{full}");
}

#[test]
fn stage_accordion_expands_active_stage_and_collapses_completed_stages() {
    let mut steps = vec![
        TraceStep::Plan {
            replace: true,
            entries: vec![
                PlanEntry {
                    id: None,
                    title: "Inspect codebase".into(),
                    status: PlanStatus::InProgress,
                },
                PlanEntry {
                    id: None,
                    title: "Edit implementation".into(),
                    status: PlanStatus::Pending,
                },
                PlanEntry {
                    id: None,
                    title: "Verify tests".into(),
                    status: PlanStatus::Pending,
                },
            ],
        },
        TraceStep::Thinking {
            text: "Checking runner and mod.".into(),
            tokens: 40,
        },
        TraceStep::Tool(ToolCall {
            id: "t1".into(),
            name: "read_file".into(),
            summary: "src/channel/runner.rs".into(),
            input: Some("Path: src/channel/runner.rs".into()),
            output: Some("ok".into()),
            done: true,
            is_error: false,
            duration_ms: Some(120),
            children: Vec::new(),
        }),
        TraceStep::Tool(ToolCall {
            id: "t2".into(),
            name: "read_file".into(),
            summary: "src/channel/mod.rs".into(),
            input: Some("Path: src/channel/mod.rs".into()),
            output: Some("ok".into()),
            done: true,
            is_error: false,
            duration_ms: Some(80),
            children: Vec::new(),
        }),
    ];

    // While stage 1 is active: stage 1 is expanded with vertical │ guide line and no duplicate spinner.
    let stage1_live: String = render_trace_lines(&steps, false, true, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        stage1_live.contains("  ◉ Inspect codebase"),
        "{stage1_live}"
    );
    assert!(
        !stage1_live.contains('⠋'),
        "no spinner on steps:\n{stage1_live}"
    );
    assert!(
        stage1_live.contains("  │ 💭 Checking runner and mod."),
        "{stage1_live}"
    );
    assert!(
        stage1_live.contains("  │   ✓ Explored 2 files (runner.rs, mod.rs)"),
        "{stage1_live}"
    );
    assert!(
        stage1_live.contains("  ○ Edit implementation"),
        "{stage1_live}"
    );

    // Move to stage 2: stage 1 collapses to a single line with step count; stage 2 expands.
    steps.push(TraceStep::Plan {
        replace: true,
        entries: vec![
            PlanEntry {
                id: None,
                title: "Inspect codebase".into(),
                status: PlanStatus::Done,
            },
            PlanEntry {
                id: None,
                title: "Edit implementation".into(),
                status: PlanStatus::InProgress,
            },
            PlanEntry {
                id: None,
                title: "Verify tests".into(),
                status: PlanStatus::Pending,
            },
        ],
    });
    steps.push(TraceStep::Tool(ToolCall {
        id: "t3".into(),
        name: "edit_file".into(),
        summary: "src/channel/mod.rs".into(),
        input: Some("Path: src/channel/mod.rs".into()),
        output: Some("+40/-5 lines".into()),
        done: false,
        is_error: false,
        duration_ms: None,
        children: Vec::new(),
    }));

    let stage2_live: String = render_trace_lines(&steps, false, true, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        stage2_live.contains("✓ Inspect codebase · ▸ 2 steps · 200ms"),
        "{stage2_live}"
    );
    assert!(
        !stage2_live.contains("Checking runner and mod."),
        "completed stage 1 should collapse:\n{stage2_live}"
    );
    assert!(
        stage2_live.contains("  ◉ Edit implementation"),
        "{stage2_live}"
    );
    assert!(
        stage2_live.contains("  │ ▸ Editing src/channel/mod.rs"),
        "active stage 2 should be expanded with │ rail and no spinner:\n{stage2_live}"
    );

    // Ctrl-O / expanded view unfolds completed stages as well with full details.
    let stage2_full: String = render_trace_lines(&steps, true, true, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        stage2_full.contains("Checking runner and mod."),
        "{stage2_full}"
    );
    assert!(
        stage2_full.contains("✓ Read src/channel/runner.rs"),
        "{stage2_full}"
    );
    assert!(
        stage2_full.contains("▸ Path: src/channel/mod.rs"),
        "{stage2_full}"
    );
}

#[test]
fn stage_accordion_supports_incremental_claude_task_create_and_update() {
    let steps = vec![
        TraceStep::Plan {
            replace: false,
            entries: vec![PlanEntry {
                id: None,
                title: "Write parser".into(),
                status: PlanStatus::Pending,
            }],
        },
        TraceStep::Plan {
            replace: false,
            entries: vec![PlanEntry {
                id: None,
                title: "Run tests".into(),
                status: PlanStatus::Pending,
            }],
        },
        TraceStep::Plan {
            replace: false,
            entries: vec![PlanEntry {
                id: Some("1".into()),
                title: String::new(),
                status: PlanStatus::InProgress,
            }],
        },
        TraceStep::Tool(ToolCall {
            id: "c1".into(),
            name: "Edit".into(),
            summary: "src/parser.rs".into(),
            input: None,
            output: None,
            done: true,
            is_error: false,
            duration_ms: Some(90),
            children: Vec::new(),
        }),
        TraceStep::Plan {
            replace: false,
            entries: vec![PlanEntry {
                id: Some("1".into()),
                title: String::new(),
                status: PlanStatus::Done,
            }],
        },
        TraceStep::Plan {
            replace: false,
            entries: vec![PlanEntry {
                id: Some("2".into()),
                title: String::new(),
                status: PlanStatus::InProgress,
            }],
        },
        TraceStep::Tool(ToolCall {
            id: "c2".into(),
            name: "Bash".into(),
            summary: "cargo test".into(),
            input: None,
            output: None,
            done: false,
            is_error: false,
            duration_ms: None,
            children: Vec::new(),
        }),
    ];

    let out: String = render_trace_lines(&steps, false, true, "⠋", 90, "", Color::Yellow)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(out.contains("✓ Write parser · ▸ 1 step · 90ms"), "{out}");
    assert!(
        !out.contains("src/parser.rs"),
        "completed task 1 should collapse:\n{out}"
    );
    assert!(out.contains("◉ Run tests"), "{out}");
    assert!(out.contains("│ ▸ Running cargo test"), "{out}");
}

#[test]
fn active_stage_and_flat_trace_cap_to_last_3_and_finished_folds_to_one_line() {
    let mut steps = vec![TraceStep::Plan {
        replace: true,
        entries: vec![
            PlanEntry {
                id: None,
                title: "Build".into(),
                status: PlanStatus::InProgress,
            },
            PlanEntry {
                id: None,
                title: "Test".into(),
                status: PlanStatus::Pending,
            },
        ],
    }];
    for i in 1..=5 {
        steps.push(TraceStep::Tool(ToolCall {
            id: format!("e{i}"),
            name: "edit_file".into(),
            summary: format!("src/f{i}.rs"),
            input: None,
            output: None,
            done: i < 5,
            is_error: false,
            duration_ms: Some(100),
            children: Vec::new(),
        }));
    }

    // Live compact view caps active stage children to `▸ 2 earlier` + last 3 items.
    let live: String = render_trace_lines(&steps, false, true, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(live.contains("▸ 2 earlier"), "{live}");
    assert!(!live.contains("f1.rs") && !live.contains("f2.rs"), "{live}");
    assert!(
        live.contains("f3.rs") && live.contains("f4.rs") && live.contains("f5.rs"),
        "{live}"
    );

    // Finished compact view folds to 1 summary line; Ctrl-O expands all 5 tools.
    let done: Vec<String> = render_trace_lines(&steps, false, false, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect();
    assert_eq!(done.len(), 1, "{done:?}");
    assert!(done[0].contains("5 steps"), "{}", done[0]);

    let full: String = render_trace_lines(&steps, true, false, "⠋", 90, "", Color::Cyan)
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(full.contains("f1.rs") && full.contains("f5.rs"), "{full}");
}

#[test]
fn steps_between_stages_attach_to_next_pending_stage_not_preamble() {
    let steps = vec![
        TraceStep::Plan {
            replace: false,
            entries: vec![PlanEntry {
                id: Some("1".into()),
                title: "Stage one".into(),
                status: PlanStatus::InProgress,
            }],
        },
        TraceStep::Plan {
            replace: false,
            entries: vec![PlanEntry {
                id: Some("2".into()),
                title: "Stage two".into(),
                status: PlanStatus::Pending,
            }],
        },
        // Stage 1 finishes BEFORE Stage 2 is marked in_progress.
        TraceStep::Plan {
            replace: false,
            entries: vec![PlanEntry {
                id: Some("1".into()),
                title: String::new(),
                status: PlanStatus::Done,
            }],
        },
        // A tool arrives in the gap between stage 1 and stage 2.
        TraceStep::Tool(ToolCall {
            id: "gap".into(),
            name: "Bash".into(),
            summary: "cargo check".into(),
            input: None,
            output: None,
            done: true,
            is_error: false,
            duration_ms: Some(120),
            children: Vec::new(),
        }),
    ];
    let (preamble, stages, _post) = build_stage_accordion(&steps).unwrap();
    assert!(
        preamble.is_empty(),
        "gap tool must not leak into preamble above checklist"
    );
    assert_eq!(
        stages[1].children.len(),
        1,
        "gap tool attaches to upcoming pending stage"
    );
}

#[test]
fn task_updates_line_up_with_creates_in_a_resumed_claude_session() {
    let plan = |id: Option<&str>, title: &str, status| TraceStep::Plan {
        replace: false,
        entries: vec![PlanEntry {
            id: id.map(str::to_string),
            title: title.into(),
            status,
        }],
    };
    let statuses = |steps: &[TraceStep]| {
        let (_, stages, _) = build_stage_accordion(steps).unwrap();
        stages
            .iter()
            .map(|s| (s.id.clone().unwrap(), s.status))
            .collect::<Vec<_>>()
    };
    use PlanStatus::{Done, InProgress, Pending};
    let titles = [
        "Back up", "Format", "Scrub", "Keys", "Clippy", "Split", "Gate",
    ];
    // Creates without captured ids (saved turns, unrecognised results):
    // this session's tasks are #11–#17, updated through #16.
    let mut steps: Vec<TraceStep> = titles.iter().map(|t| plan(None, t, Pending)).collect();
    for id in 11..=15 {
        steps.push(plan(Some(&id.to_string()), "", InProgress));
        steps.push(plan(Some(&id.to_string()), "", Done));
    }
    steps.push(plan(Some("16"), "", InProgress));
    let expected: Vec<(String, PlanStatus)> = (11..=17)
        .map(|id| {
            let status = match id {
                ..=15 => Done,
                16 => InProgress,
                _ => Pending,
            };
            (id.to_string(), status)
        })
        .collect();
    assert_eq!(statuses(&steps), expected);

    // Creates carrying the id from their result need no offset.
    let mut captured: Vec<TraceStep> = titles
        .iter()
        .zip(11..)
        .map(|(t, id)| plan(Some(&id.to_string()), t, Pending))
        .collect();
    captured.extend_from_slice(&steps[titles.len()..]);
    assert_eq!(statuses(&captured), expected);

    // A fresh session (ids from 1) is unchanged; so is an update to a task
    // from an earlier turn mixed with this turn's creates.
    let fresh = vec![
        plan(None, "One", Pending),
        plan(None, "Two", Pending),
        plan(Some("2"), "", Done),
    ];
    assert_eq!(
        statuses(&fresh),
        [("1".to_string(), Pending), ("2".to_string(), Done)]
    );
    let mixed = vec![
        plan(Some("19"), "", Done),
        plan(None, "New A", Pending),
        plan(None, "New B", Pending),
        plan(Some("22"), "", InProgress),
        plan(Some("23"), "", Done),
    ];
    assert_eq!(
        statuses(&mixed),
        [("22".to_string(), InProgress), ("23".to_string(), Done)]
    );
}
