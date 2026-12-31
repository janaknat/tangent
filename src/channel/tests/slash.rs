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
fn slash_threads_opens_the_switcher_or_a_thread_by_number() {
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

    app.run_slash(&format!("threads #{reply}"));
    assert_eq!(app.open_thread, Some(root), "a reply opens its thread");
    assert_eq!(app.focus, Focus::Thread);

    app.open_thread = None;
    app.focus = Focus::Main;
    // The singular spelling still works.
    app.run_slash(&format!("thread {root}"));
    assert_eq!(app.open_thread, Some(root));

    app.open_thread = None;
    for bad in [
        format!("threads {lone}"),
        "threads 999".into(),
        "threads x".into(),
    ] {
        app.run_slash(&bad);
        assert_eq!(app.open_thread, None, "{bad}");
        assert!(app.notice.is_some(), "{bad} explains itself");
    }

    // Without a number it opens the switcher; after a space it offers threads.
    app.focus = Focus::Main;
    assert!(!app.thread_switcher.open);
    app.run_slash("threads");
    assert!(app.thread_switcher.open);
    app.thread_switcher.close();
    app.main_input.insert_str("/threads ");
    let popup = app.slash_popup().expect("thread numbers");
    assert_eq!(popup.items[0].insert, format!("/threads {root}"));
}

#[test]
fn autocomplete_lists_each_command_once_and_aliases_still_run() {
    let listed = |name: &str| SLASH_COMMANDS.iter().any(|c| c.name == name);
    assert!(listed("trace") && listed("threads"));
    assert!(!listed("tools") && !listed("thread"));

    let mut app = app();
    app.run_slash("tools on");
    assert!(app.tools_expanded, "/tools is still an alias of /trace");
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
    assert_eq!(app.state.active_members().len(), 5);

    let (w, h) = (160u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let header = render_rows(term.backend().buffer(), w, h)[0].concat();
    assert!(header.contains("claude ✎"), "{header}");
    assert!(header.contains("gemini"), "{header}");
    assert!(header.contains("chatgpt"), "{header}");

    let extra = app
        .state
        .active_members()
        .into_iter()
        .find(|m| !matches!(m.name.as_str(), "claude" | "gemini" | "chatgpt"))
        .unwrap()
        .name
        .clone();
    assert!(
        header.contains(&extra),
        "added scientist handle appears in header: {header}"
    );
    app.run_slash(&format!("remove {extra}"));
    assert_eq!(app.state.active_members().len(), 4);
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
        &options::help_argv(MemberKind::Gemini, &agy_cmd, true),
        options::parse_help("Flags:\n  --sandbox  Run in a sandbox\n"),
    );

    let type_text = |app: &mut ChannelApp, s: &str| {
        app.main_input.text = s.into();
        app.main_input.cursor = s.chars().count();
        app.slash_sel = 0;
        app.slash_dismissed = None;
    };

    // `/writer ` lists active members; first Enter selects into input, second Enter executes.
    type_text(&mut app, "/writer ");
    let sp = app.slash_popup().expect("writer arg popup");
    let labels: Vec<&str> = sp.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["claude", "chatgpt", "gemini"]);
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.writer, "claude", "first Enter only selects");
    assert_eq!(app.main_input.text, "/writer gemini");
    assert!(app.slash_popup().is_none());
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.writer, "gemini");
    assert!(app.main_input.text.is_empty());

    // `/permissions ` lists all 3 policies; clicking selects into input, Enter applies.
    type_text(&mut app, "/permissions ");
    let _ = frame(&mut app, 110, 24);
    let auto_hit = app
        .slash_hits
        .iter()
        .find(|(_, idx)| app.slash_popup().unwrap().items[*idx].label == "auto")
        .map(|(r, _)| *r)
        .unwrap();
    click(&mut app, auto_hit.x + 1, auto_hit.y);
    assert_eq!(app.main_input.text, "/permissions auto");
    assert_eq!(
        app.state.permission_policy,
        state::PermissionPolicy::AcceptEdits
    );
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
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
    assert_eq!(labels, ["gemini", "chatgpt", "claude", "last", "all"]);

    // 2-stage `/model ` -> pick `gemini` -> shows ACP models -> first Enter selects, second applies.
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
    assert_eq!(app.main_input.text, "/model gemini gemini-4-neon");
    assert!(app.state.members["gemini"].model.is_empty());
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.members["gemini"].model, "gemini-4-neon");

    // 3-stage `/opt ` -> `claude` -> `effort` -> `high` (first Enter selects, second applies).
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
    assert_eq!(app.main_input.text, "/opt claude effort high");
    assert!(!app.state.members["claude"].options.contains_key("effort"));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.members["claude"].options["effort"], "high");

    // Selecting a zero-arg command (`/q` -> `/quit`) from the popup: first Enter selects, second executes.
    type_text(&mut app, "/q");
    assert_eq!(app.slash_popup().unwrap().items[0].label, "/quit");
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!app.quit, "first Enter only selects /quit");
    assert_eq!(app.main_input.text, "/quit");
    assert!(app.slash_popup().is_none());
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.quit);
    app.quit = false;

    // Exact `/opt claude` typed in full auto-hides the sole-match popup so Enter runs it directly.
    let before = app.state.messages.len();
    type_text(&mut app, "/opt claude");
    assert!(
        app.slash_popup().is_none(),
        "sole exact match hides popup once fully typed"
    );
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.messages.len(), before + 1);
    assert!(app.state.messages.last().unwrap().text.contains("--effort"));

    // Esc dismisses the arg popup until the text changes.
    type_text(&mut app, "/writer ");
    assert!(app.slash_popup().is_some());
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.slash_popup().is_none());
    app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert_eq!(app.slash_popup().unwrap().items[0].label, "chatgpt");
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
        MemberKind::Gemini,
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

    // Selecting `//com` from the popup: first Enter fills `//compact `, second Enter sends.
    app.main_input.text = "//com".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "//compact ");
    assert!(app.state.queued_inputs.is_empty());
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
    assert_eq!(app.main_input.text, "/model claude claude-opus-4-6");
    assert!(app.state.members["claude"].model.is_empty());
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.members["claude"].model, "claude-opus-4-6");
}

#[test]
fn slash_hops_sets_persists_resets_and_autocompletes_without_hijacking_custom_numbers() {
    let mut app = app();
    assert_eq!(app.state.max_auto_hops, 2);

    // `/hops ` opens presets with current value annotated.
    app.main_input.text = "/hops ".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    let sp = app.slash_popup().expect("/hops popup");
    let labels: Vec<&str> = sp.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["0", "2", "5", "10", "20", "default"]);
    assert!(
        sp.items[1].desc.contains("(current)"),
        "{}",
        sp.items[1].desc
    );

    // Selecting from `/hops ` popup: first Enter fills `/hops 5`, second Enter applies it.
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "/hops 5");
    assert_eq!(app.state.max_auto_hops, 2);
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.max_auto_hops, 5);

    // Typing `/hops 1` shows both `1` and `10`: first Enter selects `1` (hides popup), second runs it.
    app.main_input.text = "/hops 1".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    app.slash_dismissed = None;
    assert!(app.slash_popup().is_some());
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.main_input.text, "/hops 1");
    assert_eq!(app.state.max_auto_hops, 5, "first Enter only selects");
    assert!(app.slash_popup().is_none());
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.max_auto_hops, 1);

    // Setting larger and zero limits works, and `default` restores config default.
    app.run_slash("hops 6");
    assert_eq!(app.state.max_auto_hops, 6);
    app.run_slash("hops 0");
    assert_eq!(app.state.max_auto_hops, 0);
    app.run_slash("hops default");
    assert_eq!(app.state.max_auto_hops, app.channel_cfg.max_auto_hops);

    // Invalid input leaves the limit unchanged.
    app.run_slash("hops nope");
    assert_eq!(app.state.max_auto_hops, app.channel_cfg.max_auto_hops);

    // Typing `/permissions auto` in full hides the popup even though other
    // modes mention "auto-approved" in their descriptions, so Enter sends.
    app.main_input.text = "/permissions auto".into();
    app.main_input.cursor = app.main_input.text.chars().count();
    app.slash_dismissed = None;
    assert!(
        app.slash_popup().is_none(),
        "description-only matches must not keep popup open for exact `/permissions auto`"
    );
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.state.permission_policy, PermissionPolicy::Auto);
    assert_eq!(app.live_policy.get(), PermissionPolicy::Auto);
}

#[test]
fn leave_prompts_cover_ctrl_q_exit_done_and_detach_while_dnd_is_command_only() {
    let mut app = app();
    let (w, h) = (120u16, 20u16);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let footer = |app: &mut ChannelApp, term: &mut Terminal<TestBackend>| -> String {
        term.draw(|f| app.draw(f)).unwrap();
        render_rows(term.backend().buffer(), w, h)[h as usize - 1].concat()
    };

    // C-\ d is no longer a shortcut; /dnd toggles DND cleanly.
    assert!(!app.dnd);
    app.on_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL));
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(!app.dnd, "C-\\ d must no longer toggle DND");
    app.run_slash("dnd");
    assert!(app.dnd);
    app.run_slash("dnd");
    assert!(!app.dnd);

    // In --no-daemon mode, /detach informs the user instead of detaching.
    app.run_slash("detach");
    assert!(!app.detach);

    // Switch to daemon mode: /detach detaches immediately.
    app.daemon_mode = true;
    app.run_slash("detach");
    assert!(app.detach);
    app.detach = false;

    // Ctrl-Q in daemon mode opens QuitOrDetach prompt even with a pending permission card,
    // and choosing `d` detaches WITHOUT denying the queued permission!
    let (p_tx, p_rx) = mpsc::channel();
    app.perm_queue.push_back(PermissionRequest {
        member: "claude".into(),
        thread_root: None,
        tool_name: "Bash".into(),
        summary: "cargo test".into(),
        reason: String::new(),
        can_always: true,
        can_write: true,
        input: serde_json::json!({"command": "cargo test"}),
        reply: p_tx,
    });
    app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert_eq!(app.leave_prompt, Some(LeavePrompt::QuitOrDetach));
    let f1 = footer(&mut app, &mut term);
    assert!(f1.contains("[d] detach"), "{f1}");
    assert!(f1.contains("[q] quit"), "{f1}");
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(app.detach);
    assert!(!app.quit);
    assert!(app.leave_prompt.is_none());
    assert_eq!(app.perm_queue.len(), 1);
    assert!(
        p_rx.try_recv().is_err(),
        "detach must keep permission queued"
    );
    app.detach = false;
    app.perm_queue.clear();

    // /exit on last channel opens QuitOrDetach; Esc cancels; q quits.
    app.run_slash("exit");
    assert_eq!(app.leave_prompt, Some(LeavePrompt::QuitOrDetach));
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.leave_prompt.is_none());
    assert!(!app.quit);

    // /done on last channel opens DoneLastChannel with [n] archive & new, [d] detach, [q] archive & quit.
    let orig_id = app.state.id.clone();
    app.state
        .push_message("you", "", "keep me", None, false, false);
    app.run_slash("done");
    assert_eq!(app.leave_prompt, Some(LeavePrompt::DoneLastChannel));
    let f2 = footer(&mut app, &mut term);
    assert!(f2.contains("[n] new"), "{f2}");
    assert!(f2.contains("[d] detach"), "{f2}");
    assert!(f2.contains("[q] quit"), "{f2}");

    // Picking `n` archives the channel and opens a fresh one.
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(app.leave_prompt.is_none());
    assert!(!app.quit);
    assert_ne!(app.state.id, orig_id);
    assert!(app.archived_channels.contains(&orig_id));

    // Picking `q` on /done archives & quits without opening a spare channel.
    let second_id = app.state.id.clone();
    app.state
        .push_message("you", "", "second work", None, false, false);
    app.run_slash("done");
    assert_eq!(app.leave_prompt, Some(LeavePrompt::DoneLastChannel));
    app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert!(app.quit);
    assert!(app.archived_channels.contains(&second_id));
    assert!(app.open_order.is_empty());

    // Mouse clicks are ignored while a leave confirmation prompt is open.
    let mut app2 = super::app();
    app2.create_new_channel("other");
    let other_id = app2.state.id.clone();
    app2.leave_prompt = Some(LeavePrompt::QuitOrDetach);
    app2.header_hits
        .push((Rect::new(0, 0, 10, 1), "claude".into()));
    app2.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 2,
        row: 0,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app2.state.id, other_id);
    assert!(app2.main_input.text.is_empty());

    // Separate channel vs workspace save errors: a successful workspace save
    // must NOT clear an active channel save error.
    let mut app3 = super::app();
    app3.record_channel_save_result(Err(anyhow::anyhow!("disk full")));
    app3.record_workspace_save_result(Ok(()));
    assert!(
        app3.active_save_error()
            .is_some_and(|(e, _)| e.contains("disk full"))
    );
}

#[test]
fn copy_emits_osc52_and_extracts_code_blocks_and_doctor_posts_report() {
    let mut app = app();
    let m1 = app.state.push_message(
        "claude",
        "✎",
        "Here is the command:\n```sh\necho hello\necho world\n```\nDone.",
        None,
        false,
        false,
    );

    // `/copy` copies the latest assistant reply via OSC 52.
    app.run_slash("copy");
    assert_eq!(app.pending_raw_ansi.len(), 1);
    let seq = String::from_utf8(app.pending_raw_ansi.pop().unwrap()).unwrap();
    assert!(seq.starts_with("\x1b]52;c;") && seq.ends_with('\x07'));

    // `/copy <id> code` copies only the fenced code block.
    app.run_slash(&format!("copy #{m1} code"));
    assert_eq!(app.pending_raw_ansi.len(), 1);
    let code_seq = String::from_utf8(app.pending_raw_ansi.pop().unwrap()).unwrap();
    assert_eq!(
        code_seq,
        String::from_utf8(crate::util::osc52_copy("echo hello\necho world")).unwrap()
    );

    // `/permissions yolo-all` updates both state and live_policy: allows
    // non-edit shell commands for read-only seats and side threads while still
    // denying file-edit tools on both!
    app.run_slash("permissions yolo-all");
    assert_eq!(app.state.permission_policy, PermissionPolicy::YoloAll);
    assert_eq!(app.live_policy.get(), PermissionPolicy::YoloAll);
    let empty_always = HashSet::new();
    assert_eq!(
        runner::evaluate_permission(
            false,
            false,
            PermissionPolicy::YoloAll,
            "Bash",
            &serde_json::json!({ "command": "python3 -c 'print(1)'" }),
            "/tmp",
            &empty_always,
        ),
        runner::PermissionOutcome::Allow
    );
    assert_eq!(
        runner::evaluate_permission(
            false,
            true,
            PermissionPolicy::YoloAll,
            "Bash",
            &serde_json::json!({ "command": "python3 -c 'print(1)'" }),
            "/tmp",
            &empty_always,
        ),
        runner::PermissionOutcome::Prompt,
        "side threads must stay strictly read-only even under yolo-all"
    );
    assert!(matches!(
        runner::evaluate_permission(
            false,
            true,
            PermissionPolicy::YoloAll,
            "Edit",
            &serde_json::json!({ "file_path": "/tmp/a.rs" }),
            "/tmp",
            &empty_always,
        ),
        runner::PermissionOutcome::Deny(_)
    ));

    // Nested 4-backtick fenced code blocks extract cleanly.
    let nested = "outer:\n````md\n```rust\nfn main() {}\n```\n````\n";
    assert_eq!(
        super::super::slash::extract_last_fenced_code_block(nested).as_deref(),
        Some("```rust\nfn main() {}\n```")
    );

    // `build_doctor_report` lists configured seats cleanly.
    let report = app.build_doctor_report();
    assert!(report.contains("Tangent Doctor"), "{report}");
    assert!(report.contains("@claude"), "{report}");
}

#[test]
fn pin_injects_into_briefing_and_reinjects_after_compaction_and_unpins_cleanly() {
    let mut app = app();
    app.run_slash("pin Support Linux and macOS only");
    assert_eq!(app.state.pins.len(), 1);
    let pin_id = app.state.pins[0].id;

    // First turn briefing includes the pinned decision.
    let u1 = app
        .state
        .push_message("you", "", "@claude hello", None, false, false);
    let p1 = app.state.build_turn_prompt("claude", None, u1);
    assert!(p1.contains("[Pinned channel decisions]"), "{p1}");
    assert!(p1.contains("Support Linux and macOS only"), "{p1}");
    app.state.mark_briefed("claude", u1);
    app.state.members.get_mut("claude").unwrap().session_id = Some("s-1".into());

    // Subsequent turn with unchanged pins does NOT duplicate the pin block.
    let u2 = app
        .state
        .push_message("you", "", "@claude follow-up", None, false, false);
    let p2 = app.state.build_turn_prompt("claude", None, u2);
    assert!(!p2.contains("[Pinned channel decisions]"), "{p2}");

    // Compaction completion resets `last_pins_rev` so pinned decisions come back!
    let c_msg = app.state.push_message("claude", "✎", "", None, false, true);
    app.running.insert("claude".into(), idle_turn(c_msg));
    let _ = app.tx.send(RunnerEvent::Compacting {
        member: "claude".into(),
        msg_id: c_msg,
        active: false,
        summary: Some("367k → 24k".into()),
    });
    app.drain_runner();
    let u3 = app
        .state
        .push_message("you", "", "@claude after compact", None, false, false);
    let p3 = app.state.build_turn_prompt("claude", None, u3);
    assert!(
        p3.contains("[Pinned channel decisions]"),
        "pins must re-inject after compaction: {p3}"
    );

    // `/unpin <id>` removes the pin and notifies previously-briefed agents once.
    app.state.mark_briefed("claude", u3);
    app.run_slash(&format!("unpin {pin_id}"));
    assert!(app.state.pins.is_empty());
    let u4 = app
        .state
        .push_message("you", "", "@claude after unpin", None, false, false);
    let p4 = app.state.build_turn_prompt("claude", None, u4);
    assert!(
        p4.contains("[Pinned channel decisions cleared"),
        "removing the last pin must inform briefed agents: {p4}"
    );

    // `/pin <msg_id>` (without `#`) pins that message's text rather than the digits.
    let target_msg = app.state.push_message(
        "you",
        "",
        "Prefer small auditable commits",
        None,
        false,
        false,
    );
    app.run_slash(&format!("pin {target_msg}"));
    assert_eq!(app.state.pins.len(), 1);
    assert_eq!(app.state.pins[0].source_msg_id, Some(target_msg));
    assert_eq!(app.state.pins[0].text, "Prefer small auditable commits");
}

#[test]
fn parse_assignments_and_review_register_coordination_barriers() {
    // Semicolons inside a task are preserved; only `<handle>:` starts a new entry.
    let pairs = super::super::slash::parse_assignments(
        "claude: fix the parser; then run tests; @chatgpt: check perf",
    );
    assert_eq!(
        pairs,
        vec![
            ("claude".into(), "fix the parser; then run tests".into()),
            ("@chatgpt".into(), "check perf".into()),
        ]
    );
    // Multi-line assignments preserve nested bullet lines under each member.
    let ml = super::super::slash::parse_assignments(
        "gemini: implement\n  - handle edge cases\nclaude: review\n  - check safety\n",
    );
    assert_eq!(
        ml,
        vec![
            ("gemini".into(), "implement\n  - handle edge cases".into()),
            ("claude".into(), "review\n  - check safety".into()),
        ]
    );

    // `/diff` posts a system summary cleanly.
    let mut app = app();
    let before = app.state.messages.len();
    app.run_slash("diff");
    assert_eq!(app.state.messages.len(), before + 1);

    // `/assign` ignores ordinary colon lines (TODO:, - note:, http://), accepts
    // member names on their own line with tasks below, rejects stray leading text
    // or empty tasks, and restores the typed command into main_input on error.
    let scoped = super::super::slash::parse_assignments_for_members(
        "claude: inspect parser\nTODO: check spans\n- note: see https://example.com\nchatgpt: review perf",
        &["claude", "gemini", "chatgpt"],
    )
    .unwrap();
    assert_eq!(
        scoped,
        vec![
            (
                "claude".into(),
                "inspect parser\nTODO: check spans\n- note: see https://example.com".into()
            ),
            ("chatgpt".into(), "review perf".into()),
        ]
    );
    let standalone = super::super::slash::parse_assignments_for_members(
        "claude:\n- check the facts\nchatgpt:\n- review the tone\n- check links",
        &["claude", "gemini", "chatgpt"],
    )
    .unwrap();
    assert_eq!(
        standalone,
        vec![
            ("claude".into(), "- check the facts".into()),
            ("chatgpt".into(), "- review the tone\n- check links".into()),
        ]
    );
    assert!(
        super::super::slash::parse_assignments_for_members(
            "intro text\nclaude: check facts",
            &["claude", "chatgpt"],
        )
        .is_err()
    );
    assert!(
        super::super::slash::parse_assignments_for_members(
            "claude: check facts\nchatgpt:",
            &["claude", "chatgpt"],
        )
        .is_err()
    );
    app.main_input.clear();
    app.run_slash("assign intro text\nclaude: do thing");
    assert_eq!(app.main_input.text, "/assign intro text\nclaude: do thing");
    app.main_input.clear();
    app.run_slash("assign @nobody: do thing");
    assert_eq!(app.main_input.text, "/assign @nobody: do thing");

    // `/add tangent` is rejected because `tangent` is reserved for the coordinator.
    let err = app
        .state
        .add_member("tangent", crate::config::MemberKind::Claude, String::new())
        .unwrap_err();
    assert!(err.to_string().contains("reserved"), "{err:#}");

    // `/add --fresh claude` adds a fresh-context seat whose `last_seen_id` starts at latest.
    let latest_before = app.state.messages.last().map_or(0, |m| m.id);
    app.run_slash("add --fresh freshone claude");
    let fresh_member = app
        .state
        .members
        .get("freshone")
        .expect("freshone added via /add --fresh");
    assert_eq!(fresh_member.last_seen_id, latest_before);

    // `/add --model --fresh claude` must reject `--fresh` as a model value.
    app.notice = None;
    app.run_slash("add --model --fresh claude");
    assert!(
        app.notice
            .as_ref()
            .is_some_and(|(n, _)| n.contains("--model needs a value")),
        "{:?}",
        app.notice
    );

    // `/assign` preserves internal blank lines within a task while trimming trailing ones.
    let with_blank = super::super::slash::parse_assignments_for_members(
        "claude: first paragraph\n\nsecond paragraph\n\nchatgpt: review",
        &["claude", "chatgpt"],
    )
    .unwrap();
    assert_eq!(
        with_blank,
        vec![
            (
                "claude".into(),
                "first paragraph\n\nsecond paragraph".into()
            ),
            ("chatgpt".into(), "review".into()),
        ]
    );

    // Setting ChatGPT's Codex app-server `effort` option must NOT print a bogus
    // "not in @chatgpt's advertised options" warning even when CLI flags are cached.
    let codex_cmd = app.state.members["chatgpt"].command.clone();
    let codex_help = super::super::options::help_argv(MemberKind::Chatgpt, &codex_cmd, false);
    super::super::options::seed_flags(
        &codex_help,
        vec![super::super::options::OptionSpec {
            key: "sandbox".into(),
            arg: "<mode>".into(),
            label: String::new(),
            description: "Sandbox mode".into(),
            choices: vec!["read-only".into()],
            current: None,
            source: super::super::options::Source::Flag,
        }],
    );
    super::super::options::store_codex_efforts(
        &codex_cmd,
        vec![super::super::options::CodexModelEffort {
            model_id: "gpt-5.4".into(),
            is_default: true,
            levels: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
            default_effort: Some("medium".into()),
        }],
    );
    let msg = app.state.set_effort("chatgpt", "xhigh").unwrap();
    assert!(
        !msg.contains("not in @chatgpt's advertised options"),
        "bogus warning: {msg}"
    );
    let listing = super::super::slash::options_listing(&app.state, "chatgpt", "");
    assert!(listing.contains("effort"), "{listing}");
    assert!(
        !listing.contains("Set but not advertised: `effort=xhigh`"),
        "{listing}"
    );
}

#[test]
fn review_diff_lists_untracked_safely_without_reading_secrets_or_symlinks() {
    let dir = std::env::temp_dir().join(format!(
        "tangent-review-safe-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    };
    run_git(&["init", "-q"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("tracked.txt"), "hello\n").unwrap();
    run_git(&["add", "tracked.txt"]);
    run_git(&["commit", "-q", "-m", "init"]);

    // Untracked sensitive `.env`, normal file, and external symlink.
    std::fs::write(dir.join(".env"), "SUPER_SECRET_KEY=topsecret123\n").unwrap();
    std::fs::write(dir.join("new_mod.rs"), "pub fn new_fn() {}\n").unwrap();
    let outside = std::env::temp_dir().join(format!("tangent-outside-{}.txt", std::process::id()));
    std::fs::write(&outside, "OUTSIDE_LEAK_CONTENT").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, dir.join("escape.link")).unwrap();

    let (label, stat, patch) = super::super::slash::capture_review_diff(dir.to_str().unwrap());
    assert!(label.contains("uncommitted"), "{label}");
    assert!(stat.contains(".env (untracked — omitted"), "{stat}");
    assert!(stat.contains("new_mod.rs (untracked file"), "{stat}");
    #[cfg(unix)]
    assert!(stat.contains("escape.link (untracked symlink"), "{stat}");
    assert!(
        !patch.contains("topsecret123") && !stat.contains("topsecret123"),
        "secret contents must never be pasted into review prompt"
    );
    assert!(
        !patch.contains("OUTSIDE_LEAK_CONTENT") && !stat.contains("OUTSIDE_LEAK_CONTENT"),
        "symlink target contents must never be read"
    );

    let _ = std::fs::remove_file(&outside);
    let _ = std::fs::remove_dir_all(&dir);
}
