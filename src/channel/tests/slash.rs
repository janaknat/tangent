use super::*;

#[test]
fn slash_exit_closes_thread_or_channel_and_quit_exits_app() {
    let mut app = app();
    let main_id = app.state.id.clone();
    let root = app
        .state
        .push_message("claude", "✎", "root", None, false, false);
    app.open_thread = Some(root);
    app.focus = Focus::Thread;

    // /exit in a thread closes only the thread.
    app.run_slash("exit");
    assert!(!app.quit, "/exit in a thread must not quit the app");
    assert!(app.open_thread.is_none());
    assert_eq!(app.focus, Focus::Main);

    // /exit on the last open channel never quits the app.
    app.run_slash("exit");
    assert!(!app.quit, "/exit on last channel must not quit the app");
    assert_eq!(app.open_order.len(), 1);

    // With 2 open channels, /exit (and silent alias /close) closes only the active channel.
    app.create_new_channel("second");
    assert_eq!(app.open_order.len(), 2);
    app.run_slash("exit");
    assert!(
        !app.quit,
        "/exit in a multi-channel workspace closes only that channel"
    );
    assert_eq!(app.open_order.len(), 1);
    assert_eq!(app.state.id, main_id);

    app.create_new_channel("third");
    app.run_slash("close");
    assert!(!app.quit);
    assert_eq!(app.open_order.len(), 1);
    assert_eq!(app.state.id, main_id);

    // /quit exits the entire application.
    app.run_slash("quit");
    assert!(app.quit, "/quit exits the application");
}

#[test]
fn slash_thread_opens_a_thread_by_number() {
    let mut app = app();
    let root = app
        .state
        .push_message("gemini", "", "root", None, false, false);
    let reply = app
        .state
        .push_message("you", "", "reply", Some(root), true, false);
    let lone = app
        .state
        .push_message("you", "", "no thread here", None, false, false);

    app.run_slash(&format!("thread #{reply}"));
    assert_eq!(app.open_thread, Some(root), "a reply opens its thread");
    assert_eq!(app.focus, Focus::Thread);

    app.open_thread = None;
    app.focus = Focus::Main;
    app.run_slash(&format!("thread {root}"));
    assert_eq!(app.open_thread, Some(root));

    app.open_thread = None;
    for bad in [
        format!("thread {lone}"),
        "thread 999".into(),
        "thread".into(),
        "thread x".into(),
    ] {
        app.run_slash(&bad);
        assert_eq!(app.open_thread, None, "{bad}");
        assert!(app.notice.is_some(), "{bad} explains itself");
    }
}

#[test]
fn opt_discovers_lists_validates_and_sets_agent_options() {
    let dir = std::env::temp_dir().join(format!("tangent-opt-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let claude = dir.join("fake_claude.py");
    std::fs::write(
        &claude,
        "print('Options:')\n\
             print('  --bare                    Minimal mode')\n\
             print('  --effort <level>          Effort level (low, medium, high, xhigh, max)')\n\
             print('  --output-format <format>  Output format')\n",
    )
    .unwrap();
    let agy = dir.join("fake_agy.py");
    std::fs::write(
            &agy,
            r#"import json, sys
if "--help" in sys.argv:
    print("Flags:\n  --sandbox   Run in a sandbox\n")
    sys.exit(0)
for line in sys.stdin:
    req = json.loads(line)
    rid = req.get("id")
    if req.get("method") == "initialize":
        res = {"protocolVersion": 1}
    else:
        res = {"sessionId": "probe", "configOptions": [{"id": "thought_level", "name": "Thinking Level",
            "currentValue": "high", "options": [{"value": "low"}, {"value": "high"}, {"value": "xhigh"}]}]}
    print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}), flush=True)
"#,
        )
        .unwrap();
    let py =
        |p: &std::path::Path| vec!["python3".to_string(), "-I".into(), p.display().to_string()];
    let mut app = app();
    app.state.members.get_mut("claude").unwrap().command = py(&claude);
    app.state.members.get_mut("gemini").unwrap().command = py(&agy);

    let before = app.state.messages.len();
    app.run_slash("opt claude");
    let listing = drain_until_options(&mut app, before);
    assert!(
        listing.contains("- `--effort <level>` · low | medium | high | xhigh | max"),
        "{listing}"
    );
    assert!(listing.contains("`--bare`"), "{listing}");
    assert!(
        !listing.contains("output-format"),
        "tangent-owned flags are hidden:\n{listing}"
    );

    app.run_slash("effort claude ludicrous");
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .0
            .contains("isn't a valid effort")
    );
    assert!(app.state.members["claude"].options.is_empty());
    app.run_slash("effort claude max");
    assert_eq!(app.state.members["claude"].options["effort"], "max");
    app.run_slash("opt claude output-format text");
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .0
            .contains("managed by tangent")
    );
    app.run_slash("opt claude bare true");
    app.run_slash("opt claude effort default");
    assert_eq!(
        app.state.members["claude"].options,
        BTreeMap::from([("bare".to_string(), "true".to_string())])
    );

    let before = app.state.messages.len();
    app.run_slash("opt gemini");
    let listing = drain_until_options(&mut app, before);
    assert!(listing.contains("Session options"), "{listing}");
    assert!(
        listing.contains("`thought_level` = high (agent default) · low | high | xhigh"),
        "{listing}"
    );
    assert!(listing.contains("`--sandbox`"), "{listing}");
    app.run_slash("effort gemini max");
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .0
            .contains("low | high | xhigh")
    );
    app.run_slash("opt gemini effort xhigh");
    assert_eq!(
        app.state.members["gemini"].options["thought_level"],
        "xhigh"
    );

    // Cached now, so `/opt` posts without waiting.
    let before = app.state.messages.len();
    app.run_slash("opt gemini thought");
    assert_eq!(app.state.messages.len(), before + 1);
    assert!(
        app.state
            .messages
            .last()
            .unwrap()
            .text
            .contains("= **xhigh**")
    );
    app.run_slash("opt");
    let summary = &app.state.messages.last().unwrap().text;
    assert!(
        summary.contains("@claude: bare=true") && summary.contains("@gemini: thought_level=xhigh"),
        "{summary}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slash_add_auto_names_and_shows_in_header() {
    let mut app = app();
    app.run_slash("add claude");
    app.run_slash("add gemini");
    assert_eq!(app.state.active_members().len(), 4);

    let (w, h) = (140u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let header = render_rows(term.backend().buffer(), w, h)[0].concat();
    assert!(header.contains("claude ✎"), "{header}");
    assert!(header.contains("gemini"), "{header}");

    let extra = app
        .state
        .active_members()
        .into_iter()
        .find(|m| m.name != "claude" && m.name != "gemini")
        .unwrap()
        .name
        .clone();
    assert!(
        header.contains(&extra),
        "added scientist handle appears in header: {header}"
    );
    app.run_slash(&format!("remove {extra}"));
    assert_eq!(app.state.active_members().len(), 3);
}

#[test]
fn slash_argument_autocomplete_lists_members_modes_models_and_options() {
    let mut app = app();
    let claude_cmd = vec!["fake-claude-argpop".to_string()];
    let agy_cmd = vec!["fake-agy-argpop".to_string()];
    app.state.members.get_mut("claude").unwrap().command = claude_cmd.clone();
    app.state.members.get_mut("gemini").unwrap().command = agy_cmd.clone();

    options::seed_flags(
        &options::help_argv(MemberKind::Claude, &claude_cmd, false),
        options::parse_help(
            "Options:\n  --effort <level>  Effort level (low, medium, high, xhigh, max)\n  --bare  Minimal mode\n",
        ),
    );
    options::store_session(
        &agy_cmd,
        options::parse_acp_config_options(&serde_json::json!([
            {"id": "model", "name": "Model", "currentValue": "gemini-4-neon",
             "options": [{"value": "gemini-4-neon"}, {"value": "gemini-4-carbon"}]},
            {"id": "thought_level", "name": "Thinking Level", "currentValue": "high",
             "options": [{"value": "low"}, {"value": "high"}, {"value": "xhigh"}]}
        ])),
    );
    options::seed_flags(
        &options::help_argv(MemberKind::Agy, &agy_cmd, true),
        options::parse_help("Flags:\n  --sandbox  Run in a sandbox\n"),
    );

    let type_text = |app: &mut ChannelApp, s: &str| {
        app.main_input.text = s.into();
        app.main_input.cursor = s.chars().count();
        app.slash_sel = 0;
        app.slash_dismissed = None;
    };

    // `/writer ` lists active members; Down + Enter hands off the write baton.
    type_text(&mut app, "/writer ");
    let sp = app.slash_popup().expect("writer arg popup");
    let labels: Vec<&str> = sp.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["claude", "gemini"]);
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.writer, "gemini");
    assert!(app.main_input.text.is_empty());

    // `/permissions ` lists all 3 policies and clicking one applies it.
    type_text(&mut app, "/permissions ");
    let _ = frame(&mut app, 110, 24);
    let auto_hit = app
        .slash_hits
        .iter()
        .find(|(_, idx)| app.slash_popup().unwrap().items[*idx].label == "auto")
        .map(|(r, _)| *r)
        .unwrap();
    click(&mut app, auto_hit.x + 1, auto_hit.y);
    assert_eq!(app.state.permission_policy, state::PermissionPolicy::Auto);

    // `/default ` lists active members plus `last` and `all`.
    type_text(&mut app, "/default ");
    let labels: Vec<String> = app
        .slash_popup()
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert_eq!(labels, ["gemini", "claude", "last", "all"]);

    // 2-stage `/model ` -> pick `gemini` -> shows ACP models -> Enter applies.
    type_text(&mut app, "/model ");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "/model gemini ");
    let models: Vec<String> = app
        .slash_popup()
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert_eq!(models, ["default", "gemini-4-neon", "gemini-4-carbon"]);
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.members["gemini"].model, "gemini-4-neon");

    // 3-stage `/opt ` -> `claude` -> `effort` -> `high`.
    type_text(&mut app, "/opt cl");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "/opt claude ");
    let opts: Vec<String> = app
        .slash_popup()
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert_eq!(opts, ["effort", "bare"]);
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "/opt claude effort ");
    let vals: Vec<String> = app
        .slash_popup()
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.label)
        .collect();
    assert_eq!(vals, ["low", "medium", "high", "xhigh", "max", "default"]);
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.members["claude"].options["effort"], "high");

    // Exact `/opt claude` + Enter runs the listing directly (doesn't trap in Arg 2).
    let before = app.state.messages.len();
    type_text(&mut app, "/opt claude");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.messages.len(), before + 1);
    assert!(app.state.messages.last().unwrap().text.contains("--effort"));

    // Esc dismisses the arg popup until the text changes.
    type_text(&mut app, "/writer ");
    assert!(app.slash_popup().is_some());
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.slash_popup().is_none());
    app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert_eq!(app.slash_popup().unwrap().items[0].label, "claude");
}

#[test]
fn double_slash_forwards_native_cli_command_verbatim() {
    let mut app = app();
    // Keep both agents busy so sending queues cleanly without spawning real CLIs.
    app.running.insert("claude".into(), idle_turn(0));
    app.running.insert("gemini".into(), idle_turn(0));

    // Typing `//` closes the Tangent slash popup so Enter sends the command.
    app.main_input.text = "//compact".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    assert!(app.slash_popup().is_none());
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.queued_inputs.len(), 1);
    assert_eq!(app.state.queued_inputs[0].text, "/compact");

    // `@gemini //goal fix auth` unwraps the double slash and targets gemini only.
    app.main_input.text = "@gemini //goal fix auth".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.queued_inputs.len(), 2);
    assert_eq!(app.state.queued_inputs[1].text, "@gemini /goal fix auth");
    assert_eq!(app.state.queued_inputs[1].targets, vec!["gemini"]);

    // On a resumed session, build_turn_prompt sends `/compact` and `/goal fix auth`
    // verbatim at column 0 without a `[you]: ` prefix.
    app.state.members.get_mut("claude").unwrap().session_id = Some("c-1".into());
    app.state.mark_briefed("claude", 0);
    let m1 = app
        .state
        .push_message("you", "", "/compact", None, false, false);
    assert_eq!(app.state.build_turn_prompt("claude", None, m1), "/compact");

    app.state.members.get_mut("gemini").unwrap().session_id = Some("g-1".into());
    app.state.mark_briefed("gemini", m1);
    let m2 = app
        .state
        .push_message("you", "", "@gemini /goal fix auth", None, false, false);
    assert_eq!(
        app.state.build_turn_prompt("gemini", None, m2),
        "/goal fix auth"
    );
}

#[test]
fn double_slash_autocomplete_shows_target_agent_native_commands() {
    let mut app = app();
    let claude_cmd = vec!["fake-claude-native-cmd".to_string()];
    let agy_cmd = vec!["fake-agy-native-cmd".to_string()];
    app.state.members.get_mut("claude").unwrap().command = claude_cmd.clone();
    app.state.members.get_mut("gemini").unwrap().command = agy_cmd.clone();
    app.running.insert("claude".into(), idle_turn(0));
    app.running.insert("gemini".into(), idle_turn(0));

    options::seed_native_commands(
        MemberKind::Claude,
        &claude_cmd,
        vec![
            options::NativeCommand {
                name: "compact".into(),
                description: "Free up context by summarizing".into(),
                arg_hint: "[instructions]".into(),
            },
            options::NativeCommand {
                name: "cost".into(),
                description: "Show session cost".into(),
                arg_hint: String::new(),
            },
        ],
    );
    options::seed_native_commands(
        MemberKind::Agy,
        &agy_cmd,
        vec![
            options::NativeCommand {
                name: "compact".into(),
                description: "Compact the conversation now".into(),
                arg_hint: String::new(),
            },
            options::NativeCommand {
                name: "swarm".into(),
                description: "Launch a swarm of workers".into(),
                arg_hint: String::new(),
            },
        ],
    );

    // Default target is claude, so `//` lists claude's commands.
    app.main_input.text = "//".into();
    app.main_input.cursor = 2;
    let sp = app.slash_popup().expect("native slash popup for //");
    assert!(sp.title.contains("@claude"), "{}", sp.title);
    let labels: Vec<&str> = sp.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["//compact", "//cost"]);

    // `@gemini //` switches the list to gemini's native commands.
    app.main_input.text = "@gemini //".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    let sp = app
        .slash_popup()
        .expect("native slash popup for @gemini //");
    assert!(sp.title.contains("@gemini"), "{}", sp.title);
    let labels: Vec<&str> = sp.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["//compact", "//swarm"]);

    // Filtering `@gemini //sw` narrows to `//swarm`; Tab inserts `@gemini //swarm `.
    app.main_input.text = "@gemini //sw".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "@gemini //swarm ");
    assert!(app.slash_popup().is_none(), "space closes command popup");

    // Typing an exact native command (`//compact`) + Enter sends immediately.
    app.main_input.text = "//compact".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.queued_inputs.len(), 1);
    assert_eq!(app.state.queued_inputs[0].text, "/compact");

    // `/model claude ` surfaces live discovered Claude models (aliases + versions).
    options::seed_models(
        MemberKind::Claude,
        &claude_cmd,
        options::parse_claude_init_models(&serde_json::json!([
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default"},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5", "description": "For complex work and everyday tasks"},
            {"value": "claude-opus-4-6", "resolvedModel": "claude-opus-4-6", "displayName": "Opus 4.6", "description": "Earlier version"}
        ])),
    );
    app.main_input.text = "/model claude ".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    app.slash_sel = 0;
    app.slash_dismissed = None;
    let sp = app.slash_popup().expect("claude model popup");
    let labels: Vec<&str> = sp.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["default", "opus", "claude-opus-4-6"]);
    assert!(
        sp.items[0].desc.contains("claude-opus-5-5"),
        "{}",
        sp.items[0].desc
    );
    // Wide terminal expands the popup past 72 cols so the full description fits.
    let buf = frame(&mut app, 130, 24);
    let rendered = render_rows(&buf, 130, 24)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("claude-opus-5-5 · For complex work and everyday tasks (CLI default)"),
        "{rendered}"
    );
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.members["claude"].model, "claude-opus-4-6");
}
