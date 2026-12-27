//! Runs the built binary's CLI subcommands.

use serde_json::json;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tangent"))
}

fn runtime(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tangent-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run_with_stdin(mut cmd: Command, input: &str) -> (i32, String, String) {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn help_and_version_and_unknown_args() {
    let (code, out, _) = run_with_stdin(
        {
            let mut c = bin();
            c.arg("--help");
            c
        },
        "",
    );
    assert_eq!(code, 0);
    assert!(out.contains("tangent read-thread"), "{out}");

    let (code, out, _) = run_with_stdin(
        {
            let mut c = bin();
            c.arg("--version");
            c
        },
        "",
    );
    assert_eq!(code, 0);
    assert!(out.starts_with("tangent "), "{out}");

    let (code, _, err) = run_with_stdin(
        {
            let mut c = bin();
            c.arg("--agent");
            c
        },
        "",
    );
    assert_eq!(code, 1);
    assert!(err.contains("unknown argument `--agent`"), "{err}");
}

#[test]
fn read_thread_picks_the_channel_from_flag_env_or_latest() {
    let state = runtime("read-thread");
    let dir = state.join("tangent/channels");
    std::fs::create_dir_all(&dir).unwrap();
    let msg = |id: u64, root: Option<u64>, author: &str, text: &str| json!({"id": id, "thread_root": root, "author": author, "text": text, "time": 0});
    let channel = |id: &str, updated: u64, thread_text: &str| {
        let st = json!({
            "id": id, "created": 0, "updated": updated, "default_target": "last",
            "writer": "claude", "max_auto_hops": 2, "next_msg_id": 3, "members": {},
            "messages": [msg(1, None, "agy", "root in main"), msg(2, Some(1), "you", thread_text)],
        });
        std::fs::write(dir.join(format!("{id}.json")), st.to_string()).unwrap();
    };
    channel("ch-old", 1, "old thread reply");
    channel("ch-new", 2, "new thread reply");
    let read = |args: &[&str], env: Option<&str>| {
        let mut c = bin();
        c.arg("read-thread")
            .args(args)
            .env("XDG_STATE_HOME", &state);
        match env {
            Some(e) => c.env("TANGENT_CHANNEL", e),
            None => c.env_remove("TANGENT_CHANNEL"),
        };
        run_with_stdin(c, "")
    };

    let (code, out, err) = read(&["1"], None);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Side thread #1 in channel ch-new"), "{out}");
    assert!(
        out.contains("[agy]: root in main") && out.contains("[you]: new thread reply"),
        "{out}"
    );

    let (_, out, _) = read(&["#2"], Some("ch-old"));
    assert!(
        out.contains("[you]: old thread reply"),
        "env wins over latest: {out}"
    );

    let (_, out, _) = read(&["--channel", "ch-new", "1"], Some("ch-old"));
    assert!(
        out.contains("new thread reply"),
        "flag wins over env: {out}"
    );

    let (code, _, err) = read(&["--channel", "ch-new"], None);
    assert_eq!(code, 1);
    assert!(err.contains("usage: tangent read-thread"), "{err}");
    let (code, _, err) = read(&["9"], None);
    assert_eq!(code, 1);
    assert!(err.contains("no message #9"), "{err}");
}
