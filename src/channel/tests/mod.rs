//! Channel UI tests, grouped by area; shared helpers live here.

mod channels;
mod dispatch;
mod effort;
mod events;
mod input;
mod keys;
mod markdown;
mod prompts;
mod render;
mod slash;
mod timeline;
mod trace;
mod trust;
mod turns;

use super::*;
use crate::config::ChannelConfig;
use ratatui::backend::TestBackend;

fn app() -> ChannelApp {
    let (tx, rx) = mpsc::channel();
    let state = ChannelState::from_config(&ChannelConfig::default());
    ChannelApp::new(state, None, tx, rx)
}

fn row_text(line: &Line) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn frame(app: &mut ChannelApp, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    term.backend().buffer().clone()
}

fn click(app: &mut ChannelApp, x: u16, y: u16) {
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    });
}

fn tool(name: &str, done: bool, is_error: bool) -> ToolCall {
    ToolCall {
        id: name.into(),
        name: name.into(),
        summary: String::new(),
        input: None,
        output: None,
        done,
        is_error,
        duration_ms: None,
        children: Vec::new(),
    }
}

fn render_rows(buf: &ratatui::buffer::Buffer, w: u16, h: u16) -> Vec<Vec<String>> {
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect()
}

/// Waits for background `/opt` discovery and returns the newest message.
fn drain_until_options(app: &mut ChannelApp, before: usize) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        app.drain_runner();
        if app.state.messages.len() > before {
            return app.state.messages.last().unwrap().text.clone();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("options discovery never posted");
}

fn idle_turn(msg_id: u64) -> RunningTurn {
    RunningTurn {
        pid: 0,
        steer: None,
        msg_id,
        can_write: false,
        bypass_launched: false,
        tool: None,
        thinking: false,
        compacting: false,
        had_session: false,
        after_step: false,
        started: Instant::now(),
        thread_root: None,
        also_main: false,
        barrier_id: None,
    }
}

/// Starts a `gemini` turn in the active channel and returns the
/// `Finished` event for it handing off to `@claude` at the hop cap.
fn gemini_handoff_at_cap(app: &mut ChannelApp) -> (u64, RunnerEvent) {
    app.state.max_auto_hops = 2;
    let msg_id = app.state.push_message("gemini", "", "", None, false, true);
    app.running.insert("gemini".into(), idle_turn(msg_id));
    let ev = RunnerEvent::Finished {
        member: "gemini".into(),
        msg_id,
        thread_root: None,
        auto_hops: 2,
        session_id: None,
        final_text: Some("@claude over to you".into()),
        stats: None,
        error: None,
    };
    (msg_id, ev)
}
