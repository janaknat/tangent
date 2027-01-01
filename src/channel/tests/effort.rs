use super::*;
use crate::channel::effort::EffortScale;
use crate::channel::state::DefaultTarget;

fn key(app: &mut ChannelApp, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn screen(app: &mut ChannelApp) -> String {
    let buf = frame(app, 110, 24);
    render_rows(&buf, 110, 24)
        .into_iter()
        .map(|r| r.concat())
        .collect::<Vec<_>>()
        .join("\n")
}

fn scales(app: &ChannelApp) -> Vec<(String, EffortScale)> {
    app.effort_rows()
        .into_iter()
        .map(|r| (r.member, r.scale))
        .collect()
}

fn levels(list: &[&str]) -> EffortScale {
    EffortScale::Levels(list.iter().map(|l| l.to_string()).collect())
}

#[test]
fn effort_picker_shows_each_agents_levels_and_applies_with_keys_or_mouse() {
    let dir = std::env::temp_dir().join(format!("tangent-effort-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let claude = dir.join("fake_claude.py");
    std::fs::write(
        &claude,
        "print('Options:')\n\
         print('  --effort <level>  Effort level (low, medium, high, xhigh, max)')\n",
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
            "currentValue": "high", "options": [{"value": "low"}, {"value": "high"}]}]}
    print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}), flush=True)
"#,
    )
    .unwrap();
    let py =
        |p: &std::path::Path| vec!["python3".to_string(), "-I".into(), p.display().to_string()];
    let mut app = app();
    app.state.members.get_mut("claude").unwrap().command = py(&claude);
    app.state.members.get_mut("gemini").unwrap().command = py(&agy);
    app.state.members.get_mut("chatgpt").unwrap().enabled = false;

    // Every agent shows at once, loading until its CLI has been read.
    app.run_slash("effort");
    assert!(app.effort.open);
    assert!(screen(&mut app).contains("loading…"));
    let deadline = Instant::now() + Duration::from_secs(20);
    while !app.effort.pending.is_empty() && Instant::now() < deadline {
        app.drain_runner();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(app.effort.pending.is_empty(), "discovery never finished");
    // Claude has no known CLI default here -> keeps `default` as first stop.
    // Gemini reports `currentValue: "high"` over ACP -> omits `default` stop
    // and pre-selects `high` directly.
    assert_eq!(
        scales(&app),
        [
            (
                "claude".to_string(),
                levels(&["default", "low", "medium", "high", "xhigh", "max"])
            ),
            ("gemini".to_string(), levels(&["low", "high"])),
        ]
    );
    assert_eq!(app.effort_rows()[1].saved_level(), "high");
    let shown = screen(&mut app);
    assert!(
        shown.contains("@claude  default  low  medium  high  xhigh  max"),
        "{shown}"
    );
    assert!(shown.contains("@gemini  low  high  (default)"), "{shown}");

    // ←→ move along the selected agent's scale, ↑↓ switch agents, and Enter
    // applies every changed row at once.
    for _ in 0..3 {
        key(&mut app, KeyCode::Right);
    }
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Left);
    assert!(screen(&mut app).contains("(was high)"));
    key(&mut app, KeyCode::Enter);
    assert!(!app.effort.open);
    assert_eq!(app.state.members["claude"].options["effort"], "high");
    assert_eq!(app.state.members["gemini"].options["thought_level"], "low");

    // Esc discards; the picker opens on a named agent.
    app.run_slash("effort @gemini");
    assert_eq!(app.effort.sel, 1);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.state.members["gemini"].options["thought_level"], "low");

    // Clicking a level picks it; picking the CLI's default (or pressing `d`)
    // clears tangent's override.
    app.run_slash("effort");
    screen(&mut app);
    let hit = |app: &ChannelApp, member: &str, level: &str| {
        app.effort
            .hits
            .iter()
            .find(|(_, _, m, l)| m == member && l == level)
            .map(|(r, ..)| *r)
            .unwrap()
    };
    let max = hit(&app, "claude", "max");
    click(&mut app, max.x + 1, max.y);
    let cli_default = hit(&app, "gemini", "high");
    click(&mut app, cli_default.x + 1, cli_default.y);
    assert_eq!(app.effort.sel, 1);
    assert!(screen(&mut app).contains("(default · was low)"));
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.state.members["claude"].options["effort"], "max");
    assert!(app.state.members["gemini"].options.is_empty());

    // Pressing `d` resets an overridden row back to its default.
    app.run_slash("effort @claude");
    key(&mut app, KeyCode::Char('d'));
    key(&mut app, KeyCode::Enter);
    assert!(app.state.members["claude"].options.is_empty());

    // A level set by hand stays on the scale even if the CLI doesn't list it.
    app.state
        .members
        .get_mut("claude")
        .unwrap()
        .options
        .insert("effort".into(), "ultra".into());
    assert_eq!(
        scales(&app)[0].1,
        levels(&["default", "low", "medium", "high", "xhigh", "max", "ultra"])
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn effort_picker_explains_agents_without_levels() {
    let dir = std::env::temp_dir().join(format!("tangent-effort-none-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let claude = dir.join("fake_claude.py");
    std::fs::write(&claude, "print('Options:\\n  --bare  Minimal mode')\n").unwrap();
    let mut app = app();
    app.state.members.get_mut("claude").unwrap().command =
        vec!["python3".into(), "-I".into(), claude.display().to_string()];
    app.state.members.get_mut("gemini").unwrap().enabled = false;
    app.state.members.get_mut("chatgpt").unwrap().enabled = false;
    app.run_slash("effort");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !app.effort.pending.is_empty() && Instant::now() < deadline {
        app.drain_runner();
        std::thread::sleep(Duration::from_millis(20));
    }
    let shown = screen(&mut app);
    assert!(
        shown.contains("@claude its CLI advertises no effort levels; try /opt"),
        "{shown}"
    );
    // Arrow keys do nothing on a row without levels; Enter changes nothing.
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Enter);
    assert!(app.state.members["claude"].options.is_empty());
    assert_eq!(app.notice.as_ref().unwrap().0, "Effort unchanged");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_pill_shows_claudes_configured_effort_before_discovery() {
    let dir = std::env::temp_dir().join(format!("tangent-effort-pill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = app();
    // A command no other test uses, so its levels are never in the cache.
    let command = vec![dir.join("claude").display().to_string()];
    app.state.members.get_mut("claude").unwrap().command = command.clone();
    app.state.default_target = DefaultTarget::Member("claude".into());

    // No configured level: say so instead of leaving the value out.
    let shown = screen(&mut app);
    assert!(shown.contains(" effort: default ▾ "), "{shown}");

    std::fs::write(
        dir.join("settings.json"),
        r#"{"model":"opus","effortLevel":"medium","modelSettings":{"claude-opus-5-6":{"effortLevel":"xhigh"}}}"#,
    )
    .unwrap();
    options::TEST_CLAUDE_CONFIG_DIR.set(Some(dir.clone()));
    let shown = screen(&mut app);
    assert!(shown.contains(" effort: xhigh ▾ "), "{shown}");
    assert!(
        options::effort_info(MemberKind::Claude, &command, "").is_none(),
        "drawing the pill must not need discovery"
    );

    // The member's model picks the level, and a level set in tangent wins.
    app.state.members.get_mut("claude").unwrap().model = "haiku".into();
    let shown = screen(&mut app);
    assert!(shown.contains(" effort: medium ▾ "), "{shown}");
    app.state
        .members
        .get_mut("claude")
        .unwrap()
        .options
        .insert("effort".into(), "low".into());
    let shown = screen(&mut app);
    assert!(shown.contains(" effort: low ▾ "), "{shown}");

    // Several targets have no single level to show.
    app.state.default_target = DefaultTarget::All;
    let shown = screen(&mut app);
    assert!(shown.contains(" effort ▾ "), "{shown}");

    options::TEST_CLAUDE_CONFIG_DIR.set(None);
    let _ = std::fs::remove_dir_all(&dir);
}
