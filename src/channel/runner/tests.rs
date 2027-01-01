use super::claude::{CLAUDE_CTX_REQ_ID, ClaudeContextTracker};
use super::gemini::{acp_tool_args, agy_acp_mode_id};
use super::*;

fn spec_for(kind: MemberKind, command: Vec<String>) -> TurnSpec {
    TurnSpec {
        channel_id: String::new(),
        member: "m".into(),
        kind,
        command,
        model: String::new(),
        options: BTreeMap::new(),
        extra_args: Vec::new(),
        session_id: None,
        fork_session: false,
        can_write: true,
        permission_policy: PermissionPolicy::AcceptEdits,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "hi".into(),
        fresh_prompt: None,
        thread_root: None,
        msg_id: 1,
        auto_hops: 0,
        cwd: None,
    }
}

#[test]
fn options_and_extra_args_reach_every_launch_shape() {
    let mut claude = spec_for(MemberKind::Claude, vec!["claude".into()]);
    claude.options = [("effort", "max"), ("verbose", "true")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    claude.extra_args = vec!["--add-dir".into(), "../lib".into()];
    let argv = build_command(&claude);
    assert!(
        argv.ends_with(&[
            "--effort".into(),
            "max".into(),
            "--add-dir".into(),
            "../lib".into()
        ]),
        "{argv:?}"
    );
    assert_eq!(
        argv.iter().filter(|a| *a == "--verbose").count(),
        1,
        "reserved keys are skipped"
    );

    let mut agy = spec_for(MemberKind::Gemini, vec!["agy".into()]);
    agy.permission_policy = PermissionPolicy::Yolo;
    agy.options = [("thought_level".to_string(), "xhigh".to_string())].into();
    agy.extra_args = vec!["--sandbox".into()];
    let argv = build_command(&agy);
    assert_eq!(
        argv,
        vec!["agy", "acp", "--dangerously-skip-permissions", "--sandbox"],
        "{argv:?}"
    );
}

/// Drives `run_agy_acp_loop` against a fake `agy acp` that logs requests.
#[test]
fn task_create_entries_take_the_task_id_from_their_result() {
    assert_eq!(
        created_task_id("Task #11 created successfully: First").as_deref(),
        Some("11")
    );
    assert_eq!(created_task_id("Task created"), None);
    assert_eq!(created_task_id("Task #x created"), None);

    let dir = std::env::temp_dir().join(format!("tangent-task-ids-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake_claude.py");
    std::fs::write(
        &script,
        r#"import json, sys
sys.stdin.readline()
def out(obj):
    print(json.dumps(obj), flush=True)
def tool(tid, name, inp):
    out({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": tid, "name": name, "input": inp}]}})
def result(tid, text):
    out({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": tid, "content": text}]}})
tool("tu-a", "TaskCreate", {"subject": "First"})
tool("tu-b", "TaskCreate", {"subject": "Second"})
result("tu-a", "Task #11 created successfully: First")
result("tu-b", "Task #12 created successfully: Second")
tool("tu-c", "TaskUpdate", {"taskId": "11", "status": "completed"})
result("tu-c", "Updated task #11 status")
tool("tu-d", "TaskCreate", {"subject": "Third"})
out({"type": "result", "subtype": "success", "is_error": False, "result": "ok", "session_id": "s1"})
"#,
    )
    .unwrap();
    let command = vec![
        "python3".to_string(),
        "-I".into(),
        script.display().to_string(),
    ];
    let (tx, rx) = mpsc::channel();
    spawn_turn(spec_for(MemberKind::Claude, command), tx).unwrap();
    let mut plans = Vec::new();
    let mut tool_events = 0;
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        match ev {
            RunnerEvent::Plan { entries, .. } => {
                plans.extend(entries.into_iter().map(|e| (e.id, e.title, e.status)))
            }
            RunnerEvent::ToolStart { .. } | RunnerEvent::ToolDone { .. } => tool_events += 1,
            RunnerEvent::Finished { error, .. } => {
                assert_eq!(error, None);
                break;
            }
            _ => {}
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    let entry =
        |id: Option<&str>, title: &str, status| (id.map(str::to_string), title.to_string(), status);
    assert_eq!(
        plans,
        [
            entry(Some("11"), "First", PlanStatus::Pending),
            entry(Some("12"), "Second", PlanStatus::Pending),
            entry(Some("11"), "", PlanStatus::Done),
            // No result before the turn ended: shown, numbered by the trace.
            entry(None, "Third", PlanStatus::Pending),
        ]
    );
    assert_eq!(tool_events, 0, "plan tools never show as plain tool steps");
}

#[test]
fn acp_turn_applies_session_options_reports_rejects_and_caches_schema() {
    let dir = std::env::temp_dir().join(format!("tangent-acp-opts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("log.jsonl");
    let script = dir.join("fake_agy.py");
    std::fs::write(
        &script,
        format!(
            r#"import json, sys
if "--help" in sys.argv:
    print("Usage: agy acp [flags]\n\nFlags:\n  --sandbox   Run in a sandbox\n")
    sys.exit(0)
log = open({log:?}, "a")
log.write(json.dumps({{"argv": sys.argv[1:]}}) + "\n")
for line in sys.stdin:
    req = json.loads(line)
    log.write(line)
    log.flush()
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({{"jsonrpc": "2.0", "id": rid, "result": res}}), flush=True)
    if method == "initialize":
        reply({{"protocolVersion": 1}})
    elif method == "session/new":
        reply({{"sessionId": "s1", "configOptions": [{{"id": "thought_level", "name": "Thinking Level",
            "currentValue": "high", "options": [{{"value": "low"}}, {{"value": "high"}}]}}]}})
    elif method == "session/set_config_option" and req["params"]["configId"] == "bogus":
        print(json.dumps({{"jsonrpc": "2.0", "id": rid, "error": {{"code": -32602, "message": "unknown config option"}}}}), flush=True)
    elif method == "session/prompt":
        reply({{"stopReason": "end_turn"}})
        break
    else:
        reply({{}})
"#
        ),
    )
    .unwrap();
    let command = vec![
        "python3".to_string(),
        "-I".into(),
        script.display().to_string(),
    ];
    let mut spec = spec_for(MemberKind::Gemini, command.clone());
    spec.member = "gemini".into();
    spec.options = [("effort", "low"), ("sandbox", "true"), ("bogus", "1")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let (tx, rx) = mpsc::channel();
    spawn_turn(spec, tx).unwrap();
    let mut notices = Vec::new();
    let mut finished = None;
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        match ev {
            RunnerEvent::Notice { text, .. } => notices.push(text),
            RunnerEvent::Finished { error, .. } => {
                finished = Some(error);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(finished, Some(None), "turn should finish cleanly");
    let lines: Vec<serde_json::Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        lines[0]["argv"],
        serde_json::json!(["acp", "--sandbox"]),
        "flags from `acp --help` go on argv"
    );
    let set: Vec<(String, String)> = lines
        .iter()
        .filter(|v| v["method"] == "session/set_config_option")
        .map(|v| {
            (
                v["params"]["configId"].as_str().unwrap().to_string(),
                v["params"]["value"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        set,
        [
            ("bogus".into(), "1".into()),
            ("thought_level".into(), "low".into())
        ],
        "`effort` maps to agy's `thought_level`"
    );
    let prompt_at = lines
        .iter()
        .position(|v| v["method"] == "session/prompt")
        .unwrap();
    let last_set = lines
        .iter()
        .rposition(|v| v["method"] == "session/set_config_option")
        .unwrap();
    assert!(last_set < prompt_at, "options apply before the prompt");
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0].contains("`bogus=1`") && notices[0].contains("unknown config option"),
        "{notices:?}"
    );
    let cached = options::cached_session(&command).expect("configOptions cached");
    assert_eq!(cached[0].key, "thought_level");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn builds_claude_and_agy_commands_with_write_or_plan_modes() {
    let claude = build_command(&TurnSpec {
        channel_id: String::new(),
        member: "claude".into(),
        kind: MemberKind::Claude,
        command: vec!["claude".into()],
        model: "sonnet".into(),
        session_id: Some("s-1".into()),
        fork_session: true,
        can_write: true,
        permission_policy: PermissionPolicy::AcceptEdits,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "hi".into(),
        fresh_prompt: None,
        thread_root: None,
        msg_id: 1,
        auto_hops: 0,
        cwd: None,
        options: Default::default(),
        extra_args: Vec::new(),
    });
    assert!(
        claude
            .windows(2)
            .any(|w| w == ["--input-format", "stream-json"])
    );
    assert!(
        claude
            .windows(2)
            .any(|w| w == ["--permission-mode", "acceptEdits"])
    );
    assert!(
        claude
            .windows(2)
            .any(|w| w == ["--permission-prompt-tool", "stdio"])
    );
    assert!(claude.windows(2).any(|w| w == ["--resume", "s-1"]));
    assert!(claude.iter().any(|a| a == "--fork-session"));
    assert!(claude.windows(2).any(|w| w == ["--model", "sonnet"]));

    let claude_yolo = build_command(&TurnSpec {
        channel_id: String::new(),
        member: "claude".into(),
        kind: MemberKind::Claude,
        command: vec!["claude".into()],
        model: String::new(),
        session_id: None,
        fork_session: false,
        can_write: true,
        permission_policy: PermissionPolicy::Yolo,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "hi".into(),
        fresh_prompt: None,
        thread_root: None,
        msg_id: 1,
        auto_hops: 0,
        cwd: None,
        options: Default::default(),
        extra_args: Vec::new(),
    });
    assert!(
        claude_yolo
            .iter()
            .any(|a| a == "--dangerously-skip-permissions")
    );

    let claude_thread = build_command(&TurnSpec {
        channel_id: String::new(),
        member: "claude".into(),
        kind: MemberKind::Claude,
        command: vec!["claude".into()],
        model: String::new(),
        session_id: Some("s-1".into()),
        fork_session: true,
        can_write: false,
        permission_policy: PermissionPolicy::AcceptEdits,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "side q".into(),
        fresh_prompt: None,
        thread_root: Some(4),
        msg_id: 2,
        auto_hops: 0,
        cwd: None,
        options: Default::default(),
        extra_args: Vec::new(),
    });
    assert!(
        !claude_thread
            .windows(2)
            .any(|w| w == ["--permission-mode", "plan"]),
        "Claude side threads must not use --permission-mode plan: {claude_thread:?}"
    );
    assert!(
        claude_thread
            .windows(2)
            .any(|w| w == ["--permission-prompt-tool", "stdio"])
    );
    assert!(
        claude_thread
            .windows(2)
            .any(|w| w == ["--disallowedTools", "Edit,Write,NotebookEdit"])
    );

    let claude_ro_main = build_command(&TurnSpec {
        channel_id: String::new(),
        member: "claude".into(),
        kind: MemberKind::Claude,
        command: vec!["claude".into()],
        model: String::new(),
        session_id: None,
        fork_session: false,
        can_write: false,
        permission_policy: PermissionPolicy::AcceptEdits,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "plan detach".into(),
        fresh_prompt: None,
        thread_root: None,
        msg_id: 3,
        auto_hops: 0,
        cwd: None,
        options: Default::default(),
        extra_args: Vec::new(),
    });
    assert!(
        !claude_ro_main
            .windows(2)
            .any(|w| w == ["--permission-mode", "plan"]),
        "Read-only Claude in main must not use --permission-mode plan: {claude_ro_main:?}"
    );
    assert!(
        claude_ro_main
            .windows(2)
            .any(|w| w == ["--permission-prompt-tool", "stdio"])
    );
    assert!(
        claude_ro_main
            .windows(2)
            .any(|w| w == ["--disallowedTools", "Edit,Write,NotebookEdit"])
    );

    let agy_plan = build_command(&TurnSpec {
        channel_id: String::new(),
        member: "agy".into(),
        kind: MemberKind::Gemini,
        command: vec!["agy".into()],
        model: "flash".into(),
        session_id: Some("c-2".into()),
        fork_session: false,
        can_write: false,
        permission_policy: PermissionPolicy::AcceptEdits,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "review".into(),
        fresh_prompt: None,
        thread_root: None,
        msg_id: 2,
        auto_hops: 0,
        cwd: None,
        options: Default::default(),
        extra_args: Vec::new(),
    });
    // Read-only agy routes through ACP so read-only commands can prompt in #tangent.
    assert_eq!(agy_plan, vec!["agy", "acp"]);

    let agy_acp = build_command(&TurnSpec {
        channel_id: String::new(),
        member: "agy".into(),
        kind: MemberKind::Gemini,
        command: vec!["agy".into()],
        model: String::new(),
        session_id: None,
        fork_session: false,
        can_write: true,
        permission_policy: PermissionPolicy::AcceptEdits,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "edit".into(),
        fresh_prompt: None,
        thread_root: None,
        msg_id: 3,
        auto_hops: 0,
        cwd: None,
        options: Default::default(),
        extra_args: Vec::new(),
    });
    assert_eq!(agy_acp, vec!["agy", "acp"]);

    let agy_auto = build_command(&TurnSpec {
        channel_id: String::new(),
        member: "agy".into(),
        kind: MemberKind::Gemini,
        command: vec!["agy".into()],
        model: String::new(),
        session_id: None,
        fork_session: false,
        can_write: true,
        permission_policy: PermissionPolicy::Auto,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "edit".into(),
        fresh_prompt: None,
        thread_root: None,
        msg_id: 4,
        auto_hops: 0,
        cwd: None,
        options: Default::default(),
        extra_args: Vec::new(),
    });
    assert_eq!(agy_auto, vec!["agy", "acp"]);
    assert_eq!(
        agy_acp_mode_id(true, PermissionPolicy::Auto),
        "accept-edits"
    );
    assert_eq!(
        agy_acp_mode_id(true, PermissionPolicy::AcceptEdits),
        "accept-edits"
    );
    assert_eq!(agy_acp_mode_id(false, PermissionPolicy::Auto), "plan");

    let agy_yolo = build_command(&TurnSpec {
        channel_id: String::new(),
        member: "agy".into(),
        kind: MemberKind::Gemini,
        command: vec!["agy".into()],
        model: String::new(),
        session_id: None,
        fork_session: false,
        can_write: true,
        permission_policy: PermissionPolicy::Yolo,
        live_policy: None,
        always_allowed: AlwaysAllowed::default(),
        prompt: "edit".into(),
        fresh_prompt: None,
        thread_root: None,
        msg_id: 5,
        auto_hops: 0,
        cwd: None,
        options: Default::default(),
        extra_args: Vec::new(),
    });
    assert_eq!(
        agy_yolo,
        vec!["agy", "acp", "--dangerously-skip-permissions"]
    );
}

#[test]
fn auto_mode_allowlist_and_persistent_always_approvals() {
    assert!(is_safe_auto_command("cargo test && cargo install --path ."));
    assert!(is_safe_auto_command("git status && git diff --stat"));
    assert!(is_safe_auto_command("grep -rn 'foo' src/ | head -n 20"));
    assert!(!is_safe_auto_command("rm -rf /tmp/foo"));
    assert!(!is_safe_auto_command("sudo apt install foo"));
    assert!(!is_safe_auto_command("curl https://example.com"));
    assert!(!is_safe_auto_command("git push origin main"));
    assert!(!is_safe_auto_command("cargo test && rm -rf target"));
    assert!(!is_safe_auto_command("echo hi > file.txt"));

    assert!(should_auto_allow_tool(
        true,
        PermissionPolicy::Auto,
        "run_command",
        &serde_json::json!({"CommandLine": "cargo test && cargo install --path ."}),
        "/workspace/tangent",
        false,
    ));
    assert!(!should_auto_allow_tool(
        true,
        PermissionPolicy::Auto,
        "run_command",
        &serde_json::json!({"CommandLine": "rm -rf foo"}),
        "/workspace/tangent",
        false,
    ));
    assert!(should_auto_allow_tool(
        true,
        PermissionPolicy::Auto,
        "write_file",
        &serde_json::json!({"Path": "/workspace/tangent/src/main.rs"}),
        "/workspace/tangent",
        false,
    ));
    // Out-of-workspace file reads still prompt even in auto mode.
    assert!(!should_auto_allow_tool(
        true,
        PermissionPolicy::Auto,
        "read_file",
        &serde_json::json!({"Path": "/home/user/.claude/plans/foo.md"}),
        "/workspace/tangent",
        false,
    ));
    // `[a] Always` overrides the accept-edits prompt.
    assert!(should_auto_allow_tool(
        true,
        PermissionPolicy::AcceptEdits,
        "run_command",
        &serde_json::json!({"CommandLine": "anything"}),
        "/workspace/tangent",
        true,
    ));
}

#[test]
fn read_only_seats_auto_allow_inspection_only_in_auto_and_yolo() {
    for ok in [
        "grep -rn foo src/ | wc -l",
        "ls -la && cat Cargo.toml",
        "cargo tree -d",
        "cargo test --quiet",
        "git status && git log --oneline -5",
        "git branch -a",
        "rustfmt --check src/main.rs",
    ] {
        assert!(is_safe_read_only_command(ok), "{ok:?} should be allowed");
    }
    for bad in [
        "cargo install --path .",
        "cargo fmt",
        "cargo run",
        "cargo build --release",
        "cargo clippy --fix",
        "rustfmt src/main.rs",
        "make test",
        "npm run build",
        "go build ./...",
        "git branch new-feature",
        "git tag v1",
        "sed -i s/a/b/ f",
    ] {
        assert!(!is_safe_read_only_command(bad), "{bad:?} should prompt");
        // Most of these stay fine for the writer.
    }
    assert!(is_safe_auto_command("cargo install --path ."));

    let cwd = "/workspace/tangent";
    let grep = serde_json::json!({"CommandLine": "grep -rn foo src"});
    assert!(should_auto_allow_tool(
        false,
        PermissionPolicy::Auto,
        "run_command",
        &grep,
        cwd,
        false
    ));
    assert!(should_auto_allow_tool(
        false,
        PermissionPolicy::Yolo,
        "run_command",
        &grep,
        cwd,
        false
    ));
    assert!(!should_auto_allow_tool(
        false,
        PermissionPolicy::AcceptEdits,
        "run_command",
        &grep,
        cwd,
        false
    ));
    let install = serde_json::json!({"CommandLine": "cargo install --path ."});
    assert!(!should_auto_allow_tool(
        false,
        PermissionPolicy::Auto,
        "run_command",
        &install,
        cwd,
        false
    ));
    let in_repo = serde_json::json!({"Path": format!("{cwd}/src/main.rs")});
    assert!(should_auto_allow_tool(
        false,
        PermissionPolicy::Auto,
        "read_file",
        &in_repo,
        cwd,
        false
    ));
    assert!(!should_auto_allow_tool(
        false,
        PermissionPolicy::Yolo,
        "edit_file",
        &in_repo,
        cwd,
        false
    ));
    // Claude's Bash uses `command`.
    let ls = serde_json::json!({"command": "ls src"});
    assert!(should_auto_allow_tool(
        false,
        PermissionPolicy::Auto,
        "Bash",
        &ls,
        cwd,
        false
    ));

    // Security regressions: shell escapes, subshells, newlines, single `&`,
    // awk/sed/rg --pre/sort -o/git -c MUST NEVER be auto-approved.
    for evil in [
        "git status\nrm -rf src",
        "git status\rrm -rf src",
        "git status & rm -rf src",
        "awk 'BEGIN { system(\"rm -rf src\") }'",
        "sed '1e rm -rf src' Cargo.toml",
        "rg --pre sh foo src/",
        "sort -o src/main.rs /dev/null",
        "git -c core.pager='rm -rf src' log",
        "git diff --output=src/main.rs",
        "find . -fprintf /tmp/x '%p'",
        "(rm -rf src)",
        "{ rm -rf src; }",
        "echo 'unclosed",
    ] {
        assert!(!is_safe_auto_command(evil), "{evil:?} must be rejected");
        assert!(
            !is_safe_read_only_command(evil),
            "{evil:?} must be rejected in read-only"
        );
    }

    // Always-allowed tools NEVER bypass read-only edit denials or allow
    // arbitrary shell commands on a read-only seat.
    assert_eq!(
        evaluate_permission(
            false,
            false,
            PermissionPolicy::Yolo,
            "Edit",
            &in_repo,
            cwd,
            true,
        ),
        PermissionOutcome::Deny(
            "Read-only seats cannot edit files; ask the writer or move the baton with /writer."
        )
    );
    assert_eq!(
        evaluate_permission(
            false,
            false,
            PermissionPolicy::Auto,
            "Bash",
            &serde_json::json!({"command": "rm -rf src"}),
            cwd,
            true,
        ),
        PermissionOutcome::Prompt
    );
}

#[test]
fn acp_permission_args_fall_back_to_raw_input() {
    let tc = serde_json::json!({
        "name": "run_command",
        "rawInput": {"CommandLine": "git status"},
    });
    let args = acp_tool_args(&tc);
    assert_eq!(args["CommandLine"], "git status");
    assert!(should_auto_allow_tool(
        true,
        PermissionPolicy::Auto,
        "run_command",
        args,
        "/tmp",
        false,
    ));
    let tc =
        serde_json::json!({"args": {"CommandLine": "ls"}, "rawInput": {"CommandLine": "rm -rf /"}});
    assert_eq!(
        acp_tool_args(&tc)["CommandLine"],
        "ls",
        "args wins when present"
    );
}

#[test]
fn auto_deny_enforces_read_only_and_allows_ask_user_question() {
    // AskUserQuestion is handled interactively by tangent's question cards.
    assert!(auto_deny_reason(true, false, "AskUserQuestion").is_none());
    assert!(auto_deny_reason(false, true, "AskUserQuestion").is_none());
    // Side threads block edits and ExitPlanMode, but allow read-only commands.
    assert!(auto_deny_reason(false, true, "Edit").is_some());
    assert!(auto_deny_reason(false, true, "Write").is_some());
    assert!(auto_deny_reason(false, true, "edit_file").is_some());
    assert!(auto_deny_reason(false, true, "ExitPlanMode").is_some());
    assert!(auto_deny_reason(false, true, "Bash").is_none());
    assert!(auto_deny_reason(false, true, "run_command").is_none());
    // Read-only main seats block edits and plan-mode transitions too.
    assert!(auto_deny_reason(false, false, "Edit").is_some());
    assert!(auto_deny_reason(false, false, "write_file").is_some());
    assert!(auto_deny_reason(false, false, "ExitPlanMode").is_some());
    assert!(auto_deny_reason(false, false, "EnterPlanMode").is_some());
    // Active writer in main is allowed to edit.
    assert!(auto_deny_reason(true, false, "Edit").is_none());
    assert!(auto_deny_reason(true, false, "Bash").is_none());
}

#[test]
fn parses_ask_user_question_and_builds_answers_control_response() {
    let input = serde_json::json!({
        "questions": [
            {
                "header": "Database",
                "question": "Which DB should we use?",
                "multiSelect": false,
                "options": [
                    { "label": "SQLite", "description": "Zero-setup local file" },
                    { "label": "Postgres", "description": "Full client-server DB" }
                ]
            },
            {
                "header": "Features",
                "question": "Enable extras?",
                "multiSelect": true,
                "options": [
                    { "label": "FTS", "description": "Full-text search" },
                    { "label": "Metrics", "description": "Timing counters" }
                ]
            }
        ]
    });
    let qs = parse_ask_user_questions(&input);
    assert_eq!(qs.len(), 2);
    assert_eq!(qs[0].header, "Database");
    assert_eq!(qs[0].question, "Which DB should we use?");
    assert!(!qs[0].multi_select);
    assert_eq!(qs[0].options.len(), 2);
    assert_eq!(qs[0].options[0].label, "SQLite");
    assert!(qs[1].multi_select);

    let mut answers = BTreeMap::new();
    answers.insert("Which DB should we use?".into(), "SQLite".into());
    answers.insert("Enable extras?".into(), "FTS, Metrics".into());
    let resp = build_ask_user_question_response("req-q1", &input, QuestionReply::Answers(answers));
    assert_eq!(resp["response"]["request_id"], "req-q1");
    assert_eq!(resp["response"]["response"]["behavior"], "allow");
    assert_eq!(
        resp["response"]["response"]["updatedInput"]["answers"]["Which DB should we use?"],
        "SQLite"
    );
    assert_eq!(
        resp["response"]["response"]["updatedInput"]["answers"]["Enable extras?"],
        "FTS, Metrics"
    );
    // Preserves original `questions` array inside `updatedInput`.
    assert_eq!(
        resp["response"]["response"]["updatedInput"]["questions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let denied = build_ask_user_question_response("req-q2", &input, QuestionReply::Dismiss);
    assert_eq!(denied["response"]["response"]["behavior"], "deny");
}

#[test]
fn parses_real_claude_ndjson_lines() {
    assert!(matches!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"cargo test"},"description":"Run tests","permission_suggestions":[{"type":"addRules"}]}}"#
        ),
        ParsedLine::ControlPermission { ref request_id, ref tool_name, ref summary, suggestions: Some(_), .. }
            if request_id == "req-1" && tool_name == "Bash" && summary == "cargo test"
    ));

    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"system","subtype":"init","session_id":"s-9"}"#
        ),
        ParsedLine::Session("s-9".into())
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"system","subtype":"thinking_tokens","estimated_tokens":235}"#
        ),
        ParsedLine::Thinking {
            text: None,
            tokens: Some(235),
        }
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"stream_event","event":{"delta":{"type":"thinking_delta","thinking":""}}}"#
        ),
        ParsedLine::Thinking {
            text: None,
            tokens: None,
        }
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"stream_event","event":{"delta":{"type":"thinking_delta","thinking":"Inspecting parser."}}}"#
        ),
        ParsedLine::Thinking {
            text: Some("Inspecting parser.".into()),
            tokens: None,
        }
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-2","name":"Read","input":{"file_path":"src/main.rs","limit":50}}]}}"#
        ),
        ParsedLine::ToolStart {
            id: "tu-2".into(),
            parent_id: None,
            name: "Read".into(),
            summary: "src/main.rs".into(),
            input: Some("file_path: src/main.rs\nlimit: 50".into()),
        }
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu-1","content":"ok"}]},"tool_use_result":{"file":{"numLines":20}}}"#
        ),
        ParsedLine::ToolDone {
            id: "tu-1".into(),
            parent_id: None,
            name: String::new(),
            summary: String::new(),
            output: Some("20 lines".into()),
            is_error: false,
            duration_ms: None,
        }
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"hi"}}}"#
        ),
        ParsedLine::Delta("hi".into())
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-todo","name":"TodoWrite","input":{"todos":[{"id":"a","content":"Build","status":"in_progress"},{"id":"b","content":"Test","status":"pending"}]}}]}}"#
        ),
        ParsedLine::Plan {
            tool_id: Some("tu-todo".into()),
            replace: true,
            entries: vec![
                PlanEntry {
                    id: Some("a".into()),
                    title: "Build".into(),
                    status: PlanStatus::InProgress,
                },
                PlanEntry {
                    id: Some("b".into()),
                    title: "Test".into(),
                    status: PlanStatus::Pending,
                },
            ],
        }
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-tc","name":"TaskCreate","input":{"subject":"Add accordion"}}]}}"#
        ),
        ParsedLine::Plan {
            tool_id: Some("tu-tc".into()),
            replace: false,
            entries: vec![PlanEntry {
                id: None,
                title: "Add accordion".into(),
                status: PlanStatus::Pending,
            }],
        }
    );
    assert_eq!(
        parse_stream_line(
            MemberKind::Claude,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-tu","name":"TaskUpdate","input":{"taskId":"1","status":"completed"}}]}}"#
        ),
        ParsedLine::Plan {
            tool_id: Some("tu-tu".into()),
            replace: false,
            entries: vec![PlanEntry {
                id: Some("1".into()),
                title: String::new(),
                status: PlanStatus::Done,
            }],
        }
    );
}

#[test]
fn permission_detail_preserves_multiline_commands_and_acp_denial_reports_stop() {
    let multiline_cmd = "git add src/a.rs src/b.rs\ngit commit -m \"Wrap long permission and question cards cleanly\"";
    let claude_line = serde_json::json!({
        "type": "control_request",
        "request_id": "req-ml",
        "request": {
            "subtype": "can_use_tool",
            "tool_name": "Bash",
            "input": { "command": multiline_cmd },
            "description": "Commit changes"
        }
    })
    .to_string();
    assert!(matches!(
        parse_stream_line(MemberKind::Claude, &claude_line),
        ParsedLine::ControlPermission { ref summary, .. } if summary == multiline_cmd
    ));

    // Fake `agy acp` sends a multi-line permission request, gets denied,
    // and immediately ends `session/prompt` with `stopReason: "cancelled"`.
    let dir = std::env::temp_dir().join(format!("tangent-acp-deny-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake_agy_deny.py");
    std::fs::write(
        &script,
        r#"import json, sys
if "--help" in sys.argv:
    sys.exit(0)
cmd = "python3 -c '\nprint(1)\nprint(2)\nprint(3)\n'"
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}), flush=True)
    if method == "initialize":
        reply({"protocolVersion": 1})
    elif method == "session/new":
        reply({"sessionId": "s-deny", "configOptions": []})
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "session/request_permission",
            "params": {
                "toolCall": {
                    "name": "run_command",
                    "rawInput": {"CommandLine": cmd, "toolSummary": "Inspect state"}
                },
                "options": [
                    {"kind": "allow_once", "optionId": "allow"},
                    {"kind": "reject_once", "optionId": "deny"}
                ]
            }
        }), flush=True)
        perm_resp = json.loads(sys.stdin.readline())
        assert perm_resp["id"] == 99
        reply({"stopReason": "cancelled"})
        break
    else:
        reply({})
"#,
    )
    .unwrap();
    let command = vec![
        "python3".to_string(),
        "-I".into(),
        script.display().to_string(),
    ];
    let mut spec = spec_for(MemberKind::Gemini, command);
    spec.member = "gemini".into();
    spec.permission_policy = PermissionPolicy::AcceptEdits;
    let (tx, rx) = mpsc::channel();
    spawn_turn(spec, tx).unwrap();

    let mut perm_summary = None;
    let mut finished_text = None;
    let mut finished_err = None;
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        match ev {
            RunnerEvent::PermissionRequest(req) => {
                perm_summary = Some(req.summary.clone());
                let _ = req.reply.send(PermissionDecision::Deny);
            }
            RunnerEvent::Finished {
                final_text, error, ..
            } => {
                finished_text = final_text;
                finished_err = error;
                break;
            }
            _ => {}
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    let summary = perm_summary.expect("permission request emitted");
    assert!(
        summary.contains("print(1)\nprint(2)\nprint(3)"),
        "{summary}"
    );
    assert_eq!(finished_err, None);
    assert_eq!(
        finished_text.as_deref(),
        Some("[stopped: permission denied for run_command]")
    );
}

#[test]
fn live_policy_switch_mid_turn_auto_approves_subsequent_writer_requests() {
    let dir = std::env::temp_dir().join(format!("tangent-live-policy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake_agy_live_policy.py");
    std::fs::write(
        &script,
        r#"import json, sys
if "--help" in sys.argv:
    sys.exit(0)
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}), flush=True)
    if method == "initialize":
        reply({"protocolVersion": 1})
    elif method == "session/new":
        reply({"sessionId": "s-live", "configOptions": []})
    elif method == "session/prompt":
        for req_id, cmd in [(101, "rm -f tmp1"), (102, "rm -f tmp2")]:
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "session/request_permission",
                "params": {
                    "toolCall": {
                        "name": "run_command",
                        "rawInput": {"CommandLine": cmd}
                    },
                    "options": [
                        {"kind": "allow_once", "optionId": "allow"},
                        {"kind": "reject_once", "optionId": "deny"}
                    ]
                }
            }), flush=True)
            resp = json.loads(sys.stdin.readline())
            assert resp["id"] == req_id
            assert resp["result"]["outcome"]["optionId"] == "allow"
        print(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"text": "both ran"}
                }
            }
        }), flush=True)
        reply({"stopReason": "end_turn"})
        break
    else:
        reply({})
"#,
    )
    .unwrap();
    let live = LivePolicy::new(PermissionPolicy::AcceptEdits);
    let mut spec = spec_for(
        MemberKind::Gemini,
        vec!["python3".into(), "-I".into(), script.display().to_string()],
    );
    spec.member = "gemini".into();
    spec.can_write = true;
    spec.permission_policy = PermissionPolicy::AcceptEdits;
    spec.live_policy = Some(live.clone());

    let (tx, rx) = mpsc::channel();
    spawn_turn(spec, tx).unwrap();

    let mut prompt_count = 0usize;
    let mut chunks = String::new();
    let mut finished_err = None;
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        match ev {
            RunnerEvent::PermissionRequest(req) => {
                prompt_count += 1;
                assert!(req.can_write);
                // Switch to Yolo mid-turn before replying to the first prompt;
                // the second command in the same turn must auto-allow with no prompt.
                live.set(PermissionPolicy::Yolo);
                let _ = req.reply.send(PermissionDecision::Allow);
            }
            RunnerEvent::Chunk { text, .. } => chunks.push_str(&text),
            RunnerEvent::Finished { error, .. } => {
                finished_err = error;
                break;
            }
            _ => {}
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(finished_err, None);
    assert_eq!(prompt_count, 1, "second command should auto-allow live");
    assert_eq!(chunks, "both ran");
}

#[test]
fn claude_subagent_events_attach_parent_id_and_suppress_nested_prose() {
    let agent_call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"ag-1","name":"Agent","input":{"subagent_type":"Explore","description":"Audit auth flow"}}]}}"#;
    assert!(matches!(
        parse_stream_line(MemberKind::Claude, agent_call),
        ParsedLine::ToolStart { ref id, parent_id: None, ref name, ref summary, .. }
            if id == "ag-1" && name == "Agent" && summary == "Explore: Audit auth flow"
    ));

    let child_start = r#"{"type":"assistant","parent_tool_use_id":"ag-1","message":{"content":[{"type":"tool_use","id":"c-1","name":"Read","input":{"file_path":"src/auth.rs"}}]}}"#;
    assert!(matches!(
        parse_stream_line(MemberKind::Claude, child_start),
        ParsedLine::ToolStart { ref id, ref parent_id, ref name, ref summary, .. }
            if id == "c-1" && parent_id.as_deref() == Some("ag-1") && name == "Read" && summary == "src/auth.rs"
    ));

    let child_done = r#"{"type":"user","parent_tool_use_id":"ag-1","message":{"content":[{"type":"tool_result","tool_use_id":"c-1","content":"ok"}]}}"#;
    assert!(matches!(
        parse_stream_line(MemberKind::Claude, child_done),
        ParsedLine::ToolDone { ref id, ref parent_id, is_error: false, .. }
            if id == "c-1" && parent_id.as_deref() == Some("ag-1")
    ));

    // Nested subagent text delta must not leak into parent reply text.
    let child_text = r#"{"type":"stream_event","parent_tool_use_id":"ag-1","event":{"delta":{"type":"text_delta","text":"subagent draft"}}}"#;
    assert_eq!(
        parse_stream_line(MemberKind::Claude, child_text),
        ParsedLine::Ignore
    );
}

#[test]
fn acp_ask_question_surfaces_question_card_and_returns_selected_option() {
    let dir = std::env::temp_dir().join(format!("tangent-acp-askq-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("resp.jsonl");
    let script = dir.join("fake_agy_askq.py");
    std::fs::write(
        &script,
        format!(
            r#"import json, sys
if "--help" in sys.argv:
    sys.exit(0)
log = open({log:?}, "a")
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({{"jsonrpc": "2.0", "id": rid, "result": res}}), flush=True)
    if method == "initialize":
        reply({{"protocolVersion": 1}})
    elif method == "session/new":
        reply({{"sessionId": "s-q", "configOptions": []}})
    elif method == "session/prompt":
        print(json.dumps({{
            "jsonrpc": "2.0",
            "id": 77,
            "method": "session/request_permission",
            "params": {{
                "toolCall": {{
                    "name": "ask_question",
                    "rawInput": {{
                        "questions": [{{
                            "question": "Pick database?",
                            "is_multi_select": False,
                            "options": ["SQLite", "Postgres"]
                        }}]
                    }}
                }},
                "options": [
                    {{"optionId": "opt-0", "name": "SQLite"}},
                    {{"optionId": "opt-1", "name": "Postgres"}},
                    {{"optionId": "deny", "kind": "reject_once", "name": "Cancel"}}
                ]
            }}
        }}), flush=True)
        ans = sys.stdin.readline()
        log.write(ans)
        log.flush()
        reply({{"stopReason": "end_turn"}})
        break
    else:
        reply({{}})
"#
        ),
    )
    .unwrap();
    let command = vec![
        "python3".to_string(),
        "-I".into(),
        script.display().to_string(),
    ];
    let mut spec = spec_for(MemberKind::Gemini, command);
    spec.member = "gemini".into();
    spec.can_write = false;
    let (tx, rx) = mpsc::channel();
    spawn_turn(spec, tx).unwrap();

    let mut saw_question = None;
    let mut finished_err = Some("missing".to_string());
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        match ev {
            RunnerEvent::QuestionRequest(qreq) => {
                saw_question = Some(qreq.questions.clone());
                let mut map = BTreeMap::new();
                map.insert("Pick database?".into(), "Postgres".into());
                let _ = qreq.reply.send(QuestionReply::Answers(map));
            }
            RunnerEvent::Finished { error, .. } => {
                finished_err = error;
                break;
            }
            _ => {}
        }
    }
    let resp: serde_json::Value =
        serde_json::from_str(std::fs::read_to_string(&log).unwrap().trim()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let qs = saw_question.expect("ACP ask_question emitted QuestionRequest");
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].question, "Pick database?");
    assert_eq!(qs[0].options.len(), 2);
    assert_eq!(resp["id"], 77);
    assert_eq!(resp["result"]["outcome"]["optionId"], "opt-1");
    assert_eq!(resp["result"]["answers"]["Pick database?"], "Postgres");
    assert_eq!(finished_err, None);
}

#[test]
fn acp_silent_native_slash_command_reports_confirmation_and_caches_commands() {
    let dir = std::env::temp_dir().join(format!(
        "tangent-acp-slash-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake_agy_slash.py");
    std::fs::write(
        &script,
        r#"import json, sys
if "--help" in sys.argv:
    sys.exit(0)
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get("method"), req.get("id")
    def reply(res):
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}), flush=True)
    if method == "initialize":
        reply({"protocolVersion": 1})
    elif method == "session/new":
        reply({"sessionId": "s-c", "configOptions": []})
        print(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s-c",
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        {"name": "compact", "description": "Compact history"},
                        {"name": "swarm", "description": "Spawn swarm"}
                    ]
                }
            }
        }), flush=True)
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s-c",
                "update": {
                    "sessionUpdate": "usage_update",
                    "used": 12900,
                    "size": 1000000
                }
            }
        }), flush=True)
        reply({"stopReason": "end_turn"})
        break
    else:
        reply({})
"#,
    )
    .unwrap();
    let command = vec![
        "python3".to_string(),
        "-I".into(),
        script.display().to_string(),
    ];
    let mut spec = spec_for(MemberKind::Gemini, command.clone());
    spec.member = "gemini".into();
    spec.prompt = "/compact".into();
    let (tx, rx) = mpsc::channel();
    spawn_turn(spec, tx).unwrap();

    let mut got_final = None;
    let mut got_err = Some("missing".to_string());
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        if let RunnerEvent::Finished {
            final_text, error, ..
        } = ev
        {
            got_final = final_text;
            got_err = error;
            break;
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got_err, None);
    assert_eq!(
        got_final.as_deref(),
        Some("[ran /compact · 12.9k / 1.0M ctx]")
    );
    let cached = options::cached_native_commands(MemberKind::Gemini, &command)
        .expect("available_commands_update cached");
    let names: Vec<&str> = cached.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["compact", "swarm"]);
}

#[test]
fn claude_context_tracker_uses_real_compact_limit_live_steps_and_boundaries() {
    let mut tracker = ClaudeContextTracker::default();

    // 1. `get_context_usage` yields real compaction limit (400k - 33k = 367k)
    //    and initial token count at the start of the turn.
    let ctx = serde_json::json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": CLAUDE_CTX_REQ_ID,
            "response": {
                "totalTokens": 134_000,
                "maxTokens": 1_000_000,
                "autoCompactThreshold": 967_000,
                "autoWindowAhead": 400_000
            }
        }
    })
    .to_string();
    assert_eq!(tracker.observe_line(&ctx), Some((134_000, 367_000)));

    // 2. Subagent assistant message must be ignored.
    let sub = serde_json::json!({
        "type": "assistant",
        "parent_tool_use_id": "toolu_parent",
        "message": { "usage": { "input_tokens": 500, "output_tokens": 50 } }
    })
    .to_string();
    assert_eq!(tracker.observe_line(&sub), None);

    // 3. Top-level assistant step updates live mid-turn against 367k.
    let top = serde_json::json!({
        "type": "assistant",
        "parent_tool_use_id": null,
        "message": { "usage": {
            "input_tokens": 100,
            "cache_creation_input_tokens": 10_000,
            "cache_read_input_tokens": 150_000,
            "output_tokens": 900
        }}
    })
    .to_string();
    assert_eq!(tracker.observe_line(&top), Some((161_000, 367_000)));

    // 4. Real auto-compaction event learns `pre_tokens` and drops `used` to `post_tokens`.
    let compact = serde_json::json!({
        "type": "system",
        "subtype": "compact_boundary",
        "compact_metadata": {
            "trigger": "auto",
            "pre_tokens": 368_000,
            "post_tokens": 24_000
        }
    })
    .to_string();
    assert_eq!(tracker.observe_line(&compact), Some((24_000, 368_000)));

    // 5. `/clear` resets context usage.
    let clr = serde_json::json!({
        "type": "result",
        "local_command": "clear",
        "is_error": false
    })
    .to_string();
    assert_eq!(tracker.observe_line(&clr), Some((0, 0)));

    // 6. Fallback when `get_context_usage` wasn't seen uses 80% of modelUsage.contextWindow.
    let mut fallback = ClaudeContextTracker::default();
    let res = serde_json::json!({
        "type": "result",
        "usage": { "input_tokens": 10_000, "cache_read_input_tokens": 90_000 },
        "modelUsage": { "claude-opus-5-6": { "contextWindow": 1_000_000 } }
    })
    .to_string();
    assert_eq!(fallback.observe_line(&res), Some((100_000, 800_000)));

    // 7. Over-4000-char permission commands report how many chars were truncated.
    let huge = serde_json::json!({ "command": "x".repeat(4250) });
    let detail = permission_detail(&huge);
    assert!(detail.contains("… (250 more chars truncated)"), "{detail}");
}

#[test]
fn codex_app_server_turn_streams_deltas_approves_tools_and_reports_usage() {
    let dir = std::env::temp_dir().join(format!(
        "tangent-codex-turn-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake_codex.py");
    let log = dir.join("codex.log");
    std::fs::write(
        &script,
        format!(
            r#"import json, sys
log = open({log:?}, "a")
def send(o):
    print(json.dumps(o), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    log.write(json.dumps(req) + "\n")
    log.flush()
    m, rid = req.get("method"), req.get("id")
    if m == "initialize":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"userAgent":"fake-codex"}}}})
    elif m == "thread/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"thread":{{"id":"thr-1"}}}}}})
    elif m == "turn/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"turn":{{"id":"turn-1"}}}}}})
        send({{"jsonrpc":"2.0","method":"item/started","params":{{"item":{{"id":"c1","type":"commandExecution","command":"cargo build"}}}}}})
        send({{"jsonrpc":"2.0","id":55,"method":"item/commandExecution/requestApproval","params":{{"command":"cargo build","reason":"build crate"}}}})
        ans = json.loads(sys.stdin.readline())
        log.write(json.dumps(ans) + "\n")
        log.flush()
        send({{"jsonrpc":"2.0","method":"item/completed","params":{{"item":{{"id":"c1","type":"commandExecution","command":"cargo build","status":"completed","aggregatedOutput":"ok","exitCode":0,"durationMs":42}}}}}})
        send({{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"Built cleanly."}}}})
        send({{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{{"tokenUsage":{{"modelContextWindow":400000,"last":{{"totalTokens":80000,"inputTokens":79000,"cachedInputTokens":0,"outputTokens":1000,"reasoningOutputTokens":0}},"total":{{"totalTokens":80000,"inputTokens":79000,"cachedInputTokens":0,"outputTokens":1000,"reasoningOutputTokens":0}}}}}}}})
        send({{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"id":"turn-1","status":"completed","durationMs":120}}}}}})
        break
"#
        ),
    )
    .unwrap();
    let command = vec![
        "python3".to_string(),
        "-I".into(),
        script.display().to_string(),
    ];
    let mut spec = spec_for(MemberKind::Chatgpt, command);
    spec.member = "chatgpt".into();
    spec.can_write = true;
    spec.permission_policy = PermissionPolicy::AcceptEdits;
    spec.model = "gpt-6.3-astra".into();
    spec.options.insert("effort".into(), "high".into());
    spec.prompt = "Build the crate".into();
    let (tx, rx) = mpsc::channel();
    spawn_turn(spec, tx).unwrap();

    let mut chunks = String::new();
    let mut saw_perm = false;
    let mut saw_ctx = None;
    let mut got_sid = None;
    let mut got_err = Some("missing".to_string());
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        match ev {
            RunnerEvent::PermissionRequest(req) => {
                saw_perm = true;
                assert_eq!(req.tool_name, "Bash");
                assert!(req.summary.contains("cargo build"), "{}", req.summary);
                let _ = req.reply.send(PermissionDecision::Allow);
            }
            RunnerEvent::Chunk { text, .. } => chunks.push_str(&text),
            RunnerEvent::ContextUsage { used, limit, .. } => saw_ctx = Some((used, limit)),
            RunnerEvent::Finished {
                session_id, error, ..
            } => {
                got_sid = session_id;
                got_err = error;
                break;
            }
            _ => {}
        }
    }
    let logged = std::fs::read_to_string(&log).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(saw_perm, "expected interactive Bash approval");
    assert_eq!(chunks, "Built cleanly.");
    assert_eq!(got_sid.as_deref(), Some("thr-1"));
    assert_eq!(saw_ctx, Some((80_000, 378_947)));
    assert_eq!(got_err, None);
    assert!(logged.contains("\"decision\": \"accept\""), "{logged}");
    assert!(logged.contains("\"effort\": \"high\""), "{logged}");
}

#[test]
fn codex_failed_resume_uses_fresh_prompt_buffers_early_steer_and_reports_turn_delta() {
    let dir = std::env::temp_dir().join(format!(
        "tangent-codex-resume-{}-{}",
        std::process::id(),
        crate::util::now()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-codex-resume.py");
    let log = dir.join("rpc.log");
    std::fs::write(
        &script,
        format!(
            r#"import json, sys, time
log = open({:?}, "w")
def send(o):
    print(json.dumps(o), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    log.write(json.dumps(req) + "\n")
    log.flush()
    m, rid = req.get("method"), req.get("id")
    if m == "initialize":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"userAgent":"fake-codex"}}}})
    elif m == "thread/resume":
        send({{"jsonrpc":"2.0","id":rid,"error":{{"code":-32000,"message":"thread expired"}}}})
    elif m == "thread/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"thread":{{"id":"thr-new"}}}}}})
        # Simulate pre-turn cumulative baseline emitted before turn/start.
        send({{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{{"tokenUsage":{{"modelContextWindow":400000,"last":{{"totalTokens":50000,"inputTokens":50000,"cachedInputTokens":0,"outputTokens":0,"reasoningOutputTokens":0}},"total":{{"totalTokens":50000,"inputTokens":50000,"cachedInputTokens":0,"outputTokens":0,"reasoningOutputTokens":0}}}}}}}})
    elif m == "turn/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"turn":{{"id":"turn-2"}}}}}})
        send({{"jsonrpc":"2.0","method":"turn/started","params":{{"turn":{{"id":"turn-2"}}}}}})
        # Wait for buffered early steer to arrive before finishing.
        steer = json.loads(sys.stdin.readline())
        log.write(json.dumps(steer) + "\n")
        log.flush()
        send({{"jsonrpc":"2.0","id":steer["id"],"result":{{}}}})
        send({{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"Recovered."}}}})
        send({{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{{"tokenUsage":{{"modelContextWindow":400000,"last":{{"totalTokens":12000,"inputTokens":11000,"cachedInputTokens":500,"outputTokens":1000,"reasoningOutputTokens":200}},"total":{{"totalTokens":62000,"inputTokens":61000,"cachedInputTokens":500,"outputTokens":1000,"reasoningOutputTokens":200}}}}}}}})
        send({{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"id":"turn-2","status":"completed","durationMs":90}}}}}})
        break
"#,
            log.display().to_string()
        ),
    )
    .unwrap();
    let command = vec![
        "python3".to_string(),
        "-I".into(),
        script.display().to_string(),
    ];
    let mut spec = spec_for(MemberKind::Chatgpt, command);
    spec.member = "chatgpt".into();
    spec.can_write = false;
    spec.session_id = Some("thr-old".into());
    spec.prompt = "short resumed prompt".into();
    spec.fresh_prompt = Some("[tangent channel briefing]\nfull recovery prompt".into());
    let (tx, rx) = mpsc::channel();
    let handle = spawn_turn(spec, tx).unwrap();
    // Send a steer BEFORE turn/started arrives; it must be buffered and flushed.
    handle
        .steer
        .as_ref()
        .expect("codex steer channel")
        .send("focus on safety".into())
        .unwrap();

    let mut notices = Vec::new();
    let mut got_stats = None;
    let mut got_sid = None;
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        match ev {
            RunnerEvent::Notice { text } => notices.push(text),
            RunnerEvent::Finished {
                session_id, stats, ..
            } => {
                got_sid = session_id;
                got_stats = stats;
                break;
            }
            _ => {}
        }
    }
    let logged = std::fs::read_to_string(&log).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(got_sid.as_deref(), Some("thr-new"));
    assert!(
        notices
            .iter()
            .any(|n| n.contains("could not resume") && n.contains("full channel briefing")),
        "expected resume fallback notice: {notices:?}"
    );
    assert!(
        logged.contains("full recovery prompt"),
        "fresh_prompt must be sent on failed resume: {logged}"
    );
    assert!(
        logged.contains("\"approvalPolicy\": \"never\""),
        "read-only Codex must use approvalPolicy never: {logged}"
    );
    assert!(
        logged.contains("\"method\": \"turn/steer\"") && logged.contains("focus on safety"),
        "early steer must be buffered and flushed: {logged}"
    );
    let st = got_stats.expect("turn stats");
    assert_eq!(
        st.input_tokens, 11_000,
        "must report per-turn delta, not 61_000 cumulative total"
    );
    assert_eq!(st.output_tokens, 1_000);
}

#[test]
fn codex_context_limit_uses_18_19_and_respects_lower_config_override() {
    // 258,400 reported (95% of full window) -> 244,800 (90% of full window = 18/19).
    let limit = codex::codex_compact_limit(258_400, None);
    assert_eq!(limit, 244_800);
    let cfg = crate::config::ChannelConfig {
        default: "chatgpt".into(),
        ..Default::default()
    };
    let mut st = crate::channel::state::ChannelState::from_config(&cfg);
    let m = st.members.get_mut("chatgpt").unwrap();
    m.context_used = 240_994;
    m.context_limit = limit;
    assert_eq!(m.compaction_pct(), Some(98));

    // Lower user config override wins; higher override does not raise above 18/19.
    assert_eq!(codex::codex_compact_limit(258_400, Some(200_000)), 200_000);
    assert_eq!(codex::codex_compact_limit(258_400, Some(300_000)), 244_800);

    // End-to-end: config/read sets a lower limit (200,000), and errors fall back to 18/19.
    for (cfg_stmt, expected_limit) in [
        (
            r#"send({"jsonrpc":"2.0","id":rid,"result":{"config":{"model_auto_compact_token_limit":200000}}})"#,
            200_000u64,
        ),
        (
            r#"send({"jsonrpc":"2.0","id":rid,"error":{"code":-32601,"message":"not supported"}})"#,
            244_800u64,
        ),
    ] {
        let dir = std::env::temp_dir().join(format!(
            "tangent-codex-limit-{expected_limit}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake_codex.py");
        std::fs::write(
            &script,
            format!(
                r#"import json, sys
def send(o):
    print(json.dumps(o), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    m, rid = req.get("method"), req.get("id")
    if m == "initialize":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"userAgent":"fake-codex"}}}})
    elif m == "config/read":
        {cfg_stmt}
    elif m == "thread/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"thread":{{"id":"thr-lim"}}}}}})
    elif m == "turn/start":
        send({{"jsonrpc":"2.0","id":rid,"result":{{"turn":{{"id":"turn-1"}}}}}})
        send({{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{{"tokenUsage":{{"modelContextWindow":258400,"last":{{"totalTokens":240994,"inputTokens":240000,"cachedInputTokens":0,"outputTokens":994,"reasoningOutputTokens":0}},"total":{{"totalTokens":240994,"inputTokens":240000,"cachedInputTokens":0,"outputTokens":994,"reasoningOutputTokens":0}}}}}}}})
        send({{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"id":"turn-1","status":"completed"}}}}}})
        break
"#
            ),
        )
        .unwrap();
        let command = vec![
            "python3".to_string(),
            "-I".into(),
            script.display().to_string(),
        ];
        let mut spec = spec_for(MemberKind::Chatgpt, command);
        spec.member = "chatgpt".into();
        spec.prompt = "hi".into();
        let (tx, rx) = mpsc::channel();
        spawn_turn(spec, tx).unwrap();
        let mut saw_ctx = None;
        let mut got_err = Some("missing".to_string());
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
            match ev {
                RunnerEvent::ContextUsage { used, limit, .. } => saw_ctx = Some((used, limit)),
                RunnerEvent::Finished { error, .. } => {
                    got_err = error;
                    break;
                }
                _ => {}
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got_err, None);
        assert_eq!(saw_ctx, Some((240_994, expected_limit)));
    }
}

/// Whether `accept-edits` lets the writer run `tool` in `cwd` without asking.
fn auto_allowed(tool: &str, args: serde_json::Value, cwd: &str) -> bool {
    should_auto_allow_tool(true, PermissionPolicy::AcceptEdits, tool, &args, cwd, false)
}

#[test]
fn edits_outside_the_workspace_always_prompt() {
    let cwd = "/home/me/proj";
    for (tool, args) in [
        (
            "Edit",
            serde_json::json!({"file_path": "/home/me/proj/a.rs"}),
        ),
        ("Edit", serde_json::json!({"file_path": "src/a.rs"})),
        (
            "edit_file",
            serde_json::json!({"Path": "/home/me/proj/new/a.rs"}),
        ),
        (
            "NotebookEdit",
            serde_json::json!({"notebook_path": "/home/me/proj/a.ipynb"}),
        ),
        (
            "Edit",
            serde_json::json!({"paths": ["src/a.rs", "/home/me/proj/b.rs"]}),
        ),
    ] {
        assert!(auto_allowed(tool, args.clone(), cwd), "{tool} {args}");
    }
    for (tool, args) in [
        (
            "Edit",
            serde_json::json!({"file_path": "/home/me/other/a.rs"}),
        ),
        (
            "Edit",
            serde_json::json!({"file_path": "/home/me/project2/a.rs"}),
        ),
        (
            "Edit",
            serde_json::json!({"file_path": "/home/me/proj/../.bashrc"}),
        ),
        ("Edit", serde_json::json!({"file_path": "../a.rs"})),
        ("Write", serde_json::json!({"file_path": "~/.bashrc"})),
        (
            "NotebookEdit",
            serde_json::json!({"notebook_path": "/home/me/a.ipynb"}),
        ),
        // No verified destination: ask.
        ("Edit", serde_json::json!({})),
        ("Edit", serde_json::json!({"path": ""})),
        ("Edit", serde_json::json!({"paths": []})),
        (
            "Edit",
            serde_json::json!({"paths": ["src/a.rs", "/etc/hosts"]}),
        ),
    ] {
        assert!(!auto_allowed(tool, args.clone(), cwd), "{tool} {args}");
    }
}

#[test]
fn edits_through_symlinks_are_checked_at_their_real_destination() {
    let root = std::env::temp_dir().join(format!("tangent-symlinks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (proj, outside) = (root.join("proj"), root.join("outside"));
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let link = |to: &std::path::Path, name: &str| {
        std::os::unix::fs::symlink(to, proj.join(name)).unwrap();
    };
    link(&outside, "out");
    link(&proj.join("src"), "inner");
    link(&outside.join("not-yet"), "dangling");
    std::os::unix::fs::symlink(&proj, root.join("proj-link")).unwrap();

    let edit = |path: &str, cwd: &std::path::Path| {
        auto_allowed(
            "Edit",
            serde_json::json!({ "file_path": path }),
            cwd.to_str().unwrap(),
        )
    };
    assert!(edit("src/new/deep.rs", &proj));
    assert!(edit("inner/a.rs", &proj), "links that stay inside are fine");
    assert!(
        edit("src/a.rs", &root.join("proj-link")),
        "a linked project"
    );
    assert!(!edit("out/a.rs", &proj));
    assert!(!edit("out/new/a.rs", &proj));
    assert!(!edit("dangling", &proj), "would create the link's target");
    let _ = std::fs::remove_dir_all(&root);
}

/// Codex asks only about edits its own sandbox blocks, and the request names no
/// path: that arrives earlier, in the matching `item/started`.
#[test]
fn codex_edits_outside_the_workspace_ask_and_name_the_files() {
    let dir = std::env::temp_dir().join(format!("tangent-codex-edit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake_codex.py");
    let log = dir.join("codex.log");
    std::fs::write(
        &script,
        format!(
            r#"import json, sys
log = open({log:?}, "a")
def send(o):
    print(json.dumps(o), flush=True)
def edit(rid, item, changes):
    if changes:
        send({{"method":"item/started","params":{{"item":{{"id":item,"type":"fileChange","changes":changes}}}}}})
    send({{"id":rid,"method":"item/fileChange/requestApproval","params":{{"itemId":item,"threadId":"t","turnId":"u","startedAtMs":0}}}})
    log.write(json.loads(sys.stdin.readline())["result"]["decision"] + "\n")
    log.flush()
for line in sys.stdin:
    req = json.loads(line)
    m, rid = req.get("method"), req.get("id")
    if m == "initialize":
        send({{"id":rid,"result":{{}}}})
    elif m == "thread/start":
        send({{"id":rid,"result":{{"thread":{{"id":"t"}}}}}})
    elif m == "turn/start":
        send({{"id":rid,"result":{{"turn":{{"id":"u"}}}}}})
        up = {{"type":"update"}}
        edit(51, "in", [{{"path":"src/in.rs","diff":"","kind":up}}])
        edit(52, "out", [{{"path":"/etc/hosts","diff":"","kind":up}}])
        edit(53, "moved", [{{"path":"src/a.rs","diff":"","kind":{{"type":"update","move_path":"/etc/moved"}}}}])
        edit(54, "unknown", [])
        send({{"method":"turn/completed","params":{{"turn":{{"id":"u","status":"completed"}}}}}})
        break
"#
        ),
    )
    .unwrap();
    let mut spec = spec_for(
        MemberKind::Chatgpt,
        vec!["python3".into(), "-I".into(), script.display().to_string()],
    );
    spec.permission_policy = PermissionPolicy::AcceptEdits;
    let (tx, rx) = mpsc::channel();
    spawn_turn(spec, tx).unwrap();
    let mut asked = Vec::new();
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(20)) {
        match ev {
            RunnerEvent::PermissionRequest(req) => {
                asked.push(req.summary.clone());
                let _ = req.reply.send(PermissionDecision::Deny);
            }
            RunnerEvent::Finished { .. } => break,
            _ => {}
        }
    }
    let decisions = std::fs::read_to_string(&log).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        asked,
        [
            "/etc/hosts",
            "src/a.rs, /etc/moved",
            "files not listed by the agent"
        ]
    );
    assert_eq!(
        decisions.lines().collect::<Vec<_>>(),
        ["accept", "decline", "decline", "decline"]
    );
}

#[test]
fn always_allow_covers_only_the_approved_command_or_file() {
    let dir = std::env::temp_dir().join(format!("tangent-always-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("proj")).unwrap();
    std::fs::create_dir_all(dir.join("other")).unwrap();
    let cwd = dir.join("proj").display().to_string();
    let other = |f: &str| dir.join("other").join(f).display().to_string();
    let always = AlwaysAllowed::default();

    let test = serde_json::json!({"command": "cargo test"});
    always.allow("gemini", "Bash", &test, &cwd);
    assert!(always.covers("gemini", "Bash", &test, &cwd));
    for cmd in ["rm -rf src", "cargo test && rm -rf src", "cargo test --all"] {
        let args = serde_json::json!({"command": cmd});
        assert!(!always.covers("gemini", "Bash", &args, &cwd), "{cmd}");
    }
    assert!(!always.covers("chatgpt", "Bash", &test, &cwd), "per agent");

    // An approved file covers every edit tool, but no other file.
    let a = serde_json::json!({"file_path": other("a.txt")});
    always.allow("gemini", "Edit", &a, &cwd);
    assert!(always.covers("gemini", "edit_file", &a, &cwd));
    assert!(!always.covers("gemini", "Read", &a, &cwd), "edits only");
    let b = serde_json::json!({"file_path": other("b.txt")});
    assert!(!always.covers("gemini", "Edit", &b, &cwd));
    let both = serde_json::json!({"paths": [other("a.txt"), other("b.txt")]});
    assert!(!always.covers("gemini", "Edit", &both, &cwd));
    // Swapping the approved file for a link to another one asks again.
    std::os::unix::fs::symlink(other("b.txt"), other("a.txt")).unwrap();
    std::fs::write(other("b.txt"), "x").unwrap();
    assert!(!always.covers("gemini", "Edit", &a, &cwd));

    // Edits without a known file, and paths that climb, can only be allowed once.
    for args in [
        serde_json::json!({}),
        serde_json::json!({"paths": []}),
        serde_json::json!({"file_path": ""}),
        serde_json::json!({"file_path": "../other/a.txt"}),
    ] {
        assert!(!can_always_allow(true, "Edit", &args, &cwd), "{args}");
    }
    assert!(!can_always_allow(false, "Bash", &test, &cwd));

    // Running turns hold a clone, so a reset reaches them too.
    let running = always.clone();
    assert_eq!(always.clear(), 2);
    assert!(!running.covers("gemini", "Bash", &test, &cwd));
    let _ = std::fs::remove_dir_all(&dir);
}
