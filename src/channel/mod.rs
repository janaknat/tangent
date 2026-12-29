//! The channel UI: a Slack-like multi-agent channel where you, Claude,
//! and Antigravity (`agy`) work together in one shared timeline with
//! `@mention` routing, single-writer file-edit safety, and side-by-side
//! message threads.

mod channels;
mod chrome;
mod dispatch;
mod effort;
mod events;
pub mod hud;
mod input;
mod keys;
mod markdown;
mod modals;
mod mouse;
pub mod options;
mod prompts;
mod render;
pub mod runner;
mod slash;
pub mod state;
mod timeline;
mod trace;
mod turns;

use self::{
    events::*, input::*, keys::*, markdown::*, prompts::*, render::*, slash::*, trace::*, turns::*,
};
use effort::EffortPicker;
use timeline::BodyCache;

use crate::config::{
    ChannelConfig, ChannelKeyBase, ChannelKeySpec, ChannelKeys, Config, KeyPreset, MemberKind,
    channel_key_label, parse_channel_key,
};
use crate::util::ago;
use anyhow::{Context, Result};
use hud::{
    ChannelSwitcher, DispatchClick, DispatchItem, DispatchKind, ThreadSwitcher, attention_rank,
    canonical_cwd_str, create_git_worktree, short_dir_name,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
        KeyboardEnhancementFlags, MouseButton, MouseEvent, MouseEventKind,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use runner::{
    PausedHandoff, PermissionDecision, PermissionRequest, QuestionItem, QuestionOption,
    QuestionReply, QuestionRequest, RunnerEvent, TurnSpec,
};
use state::{
    ChannelState, ChannelStore, LivePolicy, MemberState, Message, PermissionPolicy, PlanEntry,
    PlanStatus, QueuedMessage, ToolCall, TraceStep, WorkspaceManifest,
};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const QUESTION_KEYS: &[char] = &['a', 's', 'd', 'f', 'g', 'h'];
const TANGERINE_COLOR: Color = Color::Indexed(208);
const NOTICE_FOR: Duration = Duration::from_secs(8);
const HEADER_FLASH_FOR: Duration = Duration::from_millis(220);
const STREAM_SAVE_EVERY: Duration = Duration::from_secs(2);
const SWITCHER_NEW_ID: &str = "__new__";
const SIDEBAR_WIDTH: u16 = 24;
const RECENT_DONE_FOR: Duration = Duration::from_secs(10);

pub struct Options {
    pub resume: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Main,
    Thread,
    Dispatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeavePrompt {
    /// From `Ctrl-Q` or `/exit` on the last channel: detach (if daemon) or quit.
    QuitOrDetach,
    /// From `/done` on the last channel: archive & new, detach (if daemon), or archive & quit.
    DoneLastChannel,
}

struct RunningTurn {
    pid: u32,
    steer: Option<Sender<String>>,
    msg_id: u64,
    can_write: bool,
    tool: Option<String>,
    thinking: bool,
    after_step: bool,
    started: Instant,
    thread_root: Option<u64>,
    also_main: bool,
}

#[derive(Debug, Clone)]
struct PendingTurn {
    member: String,
    thread_root: Option<u64>,
    up_to_msg_id: u64,
    auto_hops: u8,
    /// A thread turn answering a message the user also sent to main: the
    /// reply is shown in main too, and main is woken once it lands.
    also_main: bool,
}

struct ChannelSlot {
    state: ChannelState,
    main_input: TextInput,
    main_to_thread: bool,
    thread_input: TextInput,
    thread_also_main: bool,
    open_thread: Option<u64>,
    main_scroll_up: usize,
    thread_scroll_up: usize,
    running: BTreeMap<String, RunningTurn>,
    pending: VecDeque<PendingTurn>,
    perm_queue: VecDeque<PermissionRequest>,
    question_queue: VecDeque<QuestionRequest>,
    always_allowed_tools: HashMap<String, HashSet<String>>,
    live_policy: LivePolicy,
    expanded_traces: HashSet<u64>,
    /// Set when a background turn completes cleanly so the sidebar can briefly
    /// highlight `✓ done` before settling to `• unread`.
    last_done: Option<Instant>,
}

impl ChannelSlot {
    fn from_state(state: ChannelState) -> ChannelSlot {
        let mut main_input = TextInput::default();
        if !state.draft.is_empty() {
            main_input.insert_str(&state.draft);
        }
        let live_policy = LivePolicy::new(state.permission_policy);
        ChannelSlot {
            state,
            main_input,
            main_to_thread: false,
            thread_input: TextInput::default(),
            thread_also_main: false,
            open_thread: None,
            main_scroll_up: 0,
            thread_scroll_up: 0,
            running: BTreeMap::new(),
            pending: VecDeque::new(),
            perm_queue: VecDeque::new(),
            question_queue: VecDeque::new(),
            always_allowed_tools: HashMap::new(),
            live_policy,
            expanded_traces: HashSet::new(),
            last_done: None,
        }
    }
}

pub(crate) struct TerminalRestore;

impl Drop for TerminalRestore {
    fn drop(&mut self) {
        restore_terminal();
    }
}

pub(crate) fn enter_terminal() -> Result<()> {
    enable_raw_mode().context("switching terminal to raw mode")?;
    let mut stdout = std::io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture
    )?;
    let _ = execute!(
        stdout,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
    let _ = stdout.flush();
    Ok(())
}

pub(crate) fn restore_terminal() {
    let mut out = std::io::stdout();
    let _ = execute!(
        out,
        PopKeyboardEnhancementFlags,
        DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        ratatui::crossterm::cursor::Show
    );
    let _ = disable_raw_mode();
}

/// Builds `(program, args)` to attach directly to the native `claude`, `agy`,
/// or `codex` interactive TUI, resuming the member's session if one exists.
fn native_session_command(member: &MemberState) -> Result<(String, Vec<String>)> {
    let Some((prog, base_args)) = member.command.split_first() else {
        anyhow::bail!("empty command for @{}", member.name);
    };
    let mut args: Vec<String> = base_args.to_vec();
    if member.kind == crate::config::MemberKind::Chatgpt {
        if let Some(sid) = &member.session_id {
            args.extend(["resume".into(), sid.clone()]);
        }
        if !member.model.is_empty() {
            args.extend(["--model".into(), member.model.clone()]);
        }
        args.extend(
            options::plan_launch(member.kind, &member.command, false, &member.options).flags,
        );
        args.extend(member.extra_args.iter().cloned());
    } else {
        if !member.model.is_empty() {
            args.extend(["--model".into(), member.model.clone()]);
        }
        args.extend(
            options::plan_launch(member.kind, &member.command, false, &member.options).flags,
        );
        args.extend(member.extra_args.iter().cloned());
        if let Some(sid) = &member.session_id {
            args.extend(["--resume".into(), sid.clone()]);
        }
    }
    Ok((prog.clone(), args))
}

/// Suspends `tangent`'s alternate screen and attaches directly to the native
/// `claude`, `agy`, or `codex` interactive TUI, resuming the member's session if
/// one exists.
fn open_native_session(member: &MemberState, cwd: &str) -> Result<String> {
    let (prog, args) = native_session_command(member)?;
    restore_terminal();
    let mut cmd = Command::new(&prog);
    cmd.args(&args);
    if !cwd.trim().is_empty() {
        cmd.current_dir(cwd);
    }
    let status = cmd.status();
    let reenter = enter_terminal();
    reenter?;
    match status {
        Ok(s) if s.success() => Ok(format!("Returned from @{} native TUI", member.name)),
        Ok(s) => Ok(format!(
            "Returned from @{} native TUI (exit {})",
            member.name,
            s.code().unwrap_or(-1)
        )),
        Err(e) => Err(e).with_context(|| format!("launching native `{prog}` for @{}", member.name)),
    }
}

fn seed_welcome_message(st: &mut ChannelState) {
    if !st.messages.is_empty() {
        return;
    }
    let roster = st
        .active_members()
        .into_iter()
        .map(|m| {
            let w = if st.can_write(&m.name) {
                " ✎"
            } else {
                " (read-only)"
            };
            format!("@{}{w}", m.name)
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let name = st.display_name().to_string();
    st.push_message(
        "system",
        "",
        format!(
            "Welcome to #{name} ({}). Active team: {roster}.\n\
             Unmentioned messages go to {}. Type @ for mentions or / for commands.",
            st.id,
            st.default_label()
        ),
        None,
        false,
        false,
    );
    st.mark_read();
}

fn bootstrap_app_with_store(
    cfg: Config,
    opts: Options,
    daemon_mode: bool,
    store: Option<ChannelStore>,
) -> Result<ChannelApp> {
    let mut loaded_bg: Vec<ChannelState> = Vec::new();
    let mut open_order: Vec<String> = Vec::new();
    let mut archived_channels: Vec<String> = Vec::new();
    let mut dnd = false;

    // Always load workspace metadata first so archived_channels, dnd, and
    // open_channels survive both `--resume <id>` and an empty `open_channels`
    // list (e.g. after `/done` -> `q` on the last open channel).
    let mut all_open: Vec<ChannelState> = Vec::new();
    let mut active_id_from_ws: Option<String> = None;
    if let Some(s) = &store
        && let Ok(Some(ws)) = s.load_workspace()
    {
        dnd = ws.dnd;
        archived_channels = ws.archived_channels;
        active_id_from_ws = Some(ws.active_channel);
        for id in &ws.open_channels {
            if let Ok(mut ch) = s.load(id) {
                ch.sync_installed_defaults(&cfg.channel);
                open_order.push(ch.id.clone());
                all_open.push(ch);
            }
        }
    }

    let mut pruned_seats: Vec<String> = Vec::new();
    let mut st = if let Some(id) = opts.resume {
        let s = store
            .as_ref()
            .context("no state directory to resume a channel from")?;
        archived_channels.retain(|a| a != &id);
        if let Some(pos) = all_open.iter().position(|c| c.id == id) {
            let active = all_open.remove(pos);
            loaded_bg = all_open;
            active
        } else {
            let mut ch = s.load(&id)?;
            ch.sync_installed_defaults(&cfg.channel);
            if !open_order.contains(&ch.id) {
                open_order.push(ch.id.clone());
            }
            loaded_bg = all_open;
            ch
        }
    } else if !all_open.is_empty() {
        let active_idx = active_id_from_ws
            .as_deref()
            .and_then(|aid| all_open.iter().position(|c| c.id == aid))
            .unwrap_or(0);
        let active = all_open.remove(active_idx);
        loaded_bg = all_open;
        active
    } else {
        let mut fresh = ChannelState::from_config(&cfg.channel);
        pruned_seats = fresh.prune_missing_clis();
        fresh
    };
    seed_welcome_message(&mut st);

    if let Some(s) = &store {
        let mut keep = open_order.clone();
        if !keep.contains(&st.id) {
            keep.push(st.id.clone());
        }
        let pruned = s.prune_unused(&keep);
        if !pruned.is_empty() {
            archived_channels.retain(|id| !pruned.contains(id));
        }
    }

    let (tx, rx) = mpsc::channel();
    let mut app = ChannelApp::new(st, store, tx, rx);
    app.daemon_mode = daemon_mode;
    app.keys = ResolvedChannelKeys::from_config(&cfg.channel.keys);
    app.channel_cfg = cfg.channel;
    app.dnd = dnd;
    app.archived_channels = archived_channels;
    if !loaded_bg.is_empty() {
        app.open_order = open_order;
        if !app.open_order.contains(&app.state.id) {
            app.open_order.insert(0, app.state.id.clone());
        }
        for bg in loaded_bg {
            let id = bg.id.clone();
            app.bg_channels.insert(id, ChannelSlot::from_state(bg));
        }
    }
    let interrupted_count = usize::from(app.state.interrupted)
        + app
            .bg_channels
            .values()
            .filter(|s| s.state.interrupted)
            .count();
    if interrupted_count > 0 {
        app.say(format!(
            "Restored {} channel(s) — {interrupted_count} interrupted by shutdown (C-\\ j to jump)",
            app.open_order.len()
        ));
    } else if app.open_order.len() > 1 {
        app.say(format!(
            "Restored {} open channels (C-\\ j attention · C-\\ k switch)",
            app.open_order.len()
        ));
    } else if !pruned_seats.is_empty() {
        let skipped = pruned_seats
            .iter()
            .map(|n| format!("@{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        app.say(format!(
            "Single-CLI mode: skipped missing {skipped} (use /add to add seats)"
        ));
    }
    app.save();
    app.save_workspace();
    Ok(app)
}

fn bootstrap_app(cfg: Config, opts: Options, daemon_mode: bool) -> Result<ChannelApp> {
    bootstrap_app_with_store(cfg, opts, daemon_mode, ChannelStore::locate().ok())
}

pub fn run(cfg: Config, opts: Options) -> Result<i32> {
    let _instance_lock = crate::daemon::acquire_instance_lock(false)?;
    let mut app = bootstrap_app(cfg, opts, false)?;

    enter_terminal()?;
    let _restore = TerminalRestore;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    let mut terminal = Terminal::new(CrosstermBackend::new(std::io::stdout()))?;
    terminal.clear()?;

    let mut last_tick = Instant::now();
    let mut last_idle_refresh = Instant::now();
    // Event-driven rendering: only redraw when state, input, or timers changed.
    let mut dirty = true;
    // A non-burst event read while draining a burst; handled after the next
    // draw so clicks and keys always see the layout they were aimed at.
    let mut carried: Option<TermEvent> = None;
    loop {
        if app.drain_runner() {
            dirty = true;
        }
        if let Some(member_name) = app.pending_open.take()
            && let Some(member) = app.state.members.get(&member_name).cloned()
        {
            let cwd = app.state.effective_cwd();
            match open_native_session(&member, &cwd) {
                Ok(msg) => app.say(msg),
                Err(e) => app.say(format!("{e:#}")),
            }
            terminal.clear()?;
            dirty = true;
        }
        if app.quit {
            break;
        }
        if dirty {
            terminal.draw(|f| app.draw(f))?;
            dirty = false;
            last_idle_refresh = Instant::now();
        }

        let any_running =
            !app.running.is_empty() || app.bg_channels.values().any(|s| !s.running.is_empty());
        let timeout = if any_running || app.header_flash.is_some() {
            Duration::from_millis(60)
        } else {
            Duration::from_millis(250)
        };
        let mut next = carried.take();
        if next.is_none() && event::poll(timeout)? {
            next = Some(event::read()?);
        }
        // A trackpad flick queues dozens of scroll/move events; apply every
        // queued one before the next draw instead of redrawing per event.
        let mut handled = 0;
        while let Some(ev) = next.take() {
            let burst = is_burst_event(&ev);
            app.on_event(ev);
            dirty = true;
            handled += 1;
            if !burst || handled >= MAX_EVENTS_PER_FRAME || !event::poll(Duration::ZERO)? {
                break;
            }
            let ev = event::read()?;
            if is_burst_event(&ev) {
                next = Some(ev);
            } else {
                carried = Some(ev);
            }
        }
        if last_tick.elapsed() >= Duration::from_millis(100) {
            if app.tick() {
                dirty = true;
            }
            last_tick = Instant::now();
        }
        if !dirty && last_idle_refresh.elapsed() >= Duration::from_secs(30) {
            dirty = true;
        }
    }
    app.shutdown();
    Ok(0)
}

/// Runs tangent as a headless background daemon serving one attached terminal
/// client at a time over a `0600` Unix socket. When no client is attached,
/// rendering is skipped while agent turns, queues, and saves continue running.
pub fn run_daemon(cfg: Config, opts: Options) -> Result<i32> {
    use crate::daemon::{
        ClientMsg, ClientWriter, DaemonInput, RemoteBackend, ServerMsg, build_fingerprint,
        daemon_shutdown_requested, start_daemon_listener,
    };

    let (_daemon_guard, daemon_rx) = start_daemon_listener()?;
    let daemon_build_id = build_fingerprint();
    let mut app = bootstrap_app(cfg, opts, true)?;
    let mut terminal = Terminal::new(RemoteBackend::new(120, 36))?;

    struct AttachedClient {
        id: u64,
        writer: ClientWriter,
        in_native_open: bool,
    }
    let mut attached: Option<AttachedClient> = None;

    let mut last_tick = Instant::now();
    let mut last_idle_refresh = Instant::now();
    let mut dirty = false;
    // Non-burst event received while draining a mouse scroll/move burst;
    // held until after the next draw so clicks always hit the redrawn layout.
    let mut carried: Option<DaemonInput> = None;

    loop {
        if daemon_shutdown_requested() {
            app.quit = true;
        }
        if app.drain_runner() {
            dirty = true;
        }
        if let Some(member_name) = app.pending_open.take()
            && let Some(member) = app.state.members.get(&member_name).cloned()
        {
            if let Some(client) = attached.as_mut() {
                match native_session_command(&member) {
                    Ok((prog, args)) => {
                        let cwd = app.state.effective_cwd();
                        if client.writer.send_json(ServerMsg::OpenNative {
                            member: member.name.clone(),
                            prog,
                            args,
                            cwd,
                        }) {
                            client.in_native_open = true;
                        } else {
                            attached = None;
                        }
                    }
                    Err(e) => {
                        app.say(format!("{e:#}"));
                        dirty = true;
                    }
                }
            } else {
                app.say("Attach a terminal before running /open");
            }
        }
        if app.detach {
            app.detach = false;
            app.leave_prompt = None;
            if let Some(client) = attached.take() {
                client.writer.finish_with(ServerMsg::Detached {
                    reason:
                        "Detached — run `tangent` to reattach, or `tangent kill-server` to stop"
                            .into(),
                });
            }
        }
        if app.quit {
            if let Some(client) = attached.take() {
                client.writer.finish_with(ServerMsg::Shutdown);
            }
            break;
        }
        if dirty
            && let Some(client) = attached.as_ref()
            && !client.in_native_open
        {
            if terminal.draw(|f| app.draw(f)).is_ok() {
                let bytes = terminal.backend_mut().take_bytes();
                if !bytes.is_empty() && !client.writer.send_ansi(bytes) {
                    attached = None;
                }
            }
            dirty = false;
            last_idle_refresh = Instant::now();
        }

        let any_running =
            !app.running.is_empty() || app.bg_channels.values().any(|s| !s.running.is_empty());
        let timeout = if any_running || app.header_flash.is_some() {
            Duration::from_millis(60)
        } else {
            Duration::from_millis(250)
        };

        let mut handled = 0usize;
        let mut next = carried
            .take()
            .or_else(|| daemon_rx.recv_timeout(timeout).ok());
        while let Some(ev) = next.take() {
            let mut continue_burst = false;
            match ev {
                DaemonInput::KillServer => {
                    app.quit = true;
                    break;
                }
                DaemonInput::Attach {
                    client_id,
                    writer,
                    cols,
                    rows,
                    build_id,
                    resume,
                } => {
                    if attached.as_ref().is_some_and(|c| c.in_native_open) {
                        writer.finish_with(ServerMsg::Detached {
                            reason: "Another terminal has a native /open session active — exit it first, then run `tangent` again".into(),
                        });
                        continue;
                    }
                    if let Some(prev) = attached.take() {
                        prev.writer.finish_with(ServerMsg::Detached {
                            reason: "Detached — attached from another terminal".into(),
                        });
                    }
                    if let Some(cid) = resume {
                        app.switch_channel(&cid);
                    }
                    if !build_id.is_empty() && build_id != daemon_build_id {
                        app.say(
                            "Daemon is running an older tangent binary — /quit and restart to pick up the new build",
                        );
                    }
                    let cols = cols.max(1);
                    let rows = rows.max(1);
                    terminal.backend_mut().set_size(cols, rows);
                    let _ = terminal.resize(Rect::new(0, 0, cols, rows));
                    let _ = terminal.clear();
                    attached = Some(AttachedClient {
                        id: client_id,
                        writer,
                        in_native_open: false,
                    });
                    dirty = true;
                }
                DaemonInput::Disconnect { client_id } => {
                    if attached.as_ref().is_some_and(|c| c.id == client_id) {
                        attached = None;
                        app.leave_prompt = None;
                    }
                }
                DaemonInput::Client { client_id, msg } => {
                    if attached.as_ref().is_none_or(|c| c.id != client_id) {
                        continue;
                    }
                    match msg {
                        ClientMsg::Resize { cols, rows } => {
                            let cols = cols.max(1);
                            let rows = rows.max(1);
                            terminal.backend_mut().set_size(cols, rows);
                            let _ = terminal.resize(Rect::new(0, 0, cols, rows));
                            dirty = true;
                        }
                        ClientMsg::OpenDone {
                            message,
                            cols,
                            rows,
                        } => {
                            if let Some(c) = attached.as_mut() {
                                c.in_native_open = false;
                            }
                            app.say(message);
                            let cols = cols.max(1);
                            let rows = rows.max(1);
                            terminal.backend_mut().set_size(cols, rows);
                            let _ = terminal.resize(Rect::new(0, 0, cols, rows));
                            let _ = terminal.clear();
                            dirty = true;
                        }
                        other => {
                            if let Some(tev) = other.to_term_event() {
                                continue_burst = is_burst_event(&tev);
                                app.on_event(tev);
                                dirty = true;
                            }
                        }
                    }
                }
            }
            handled += 1;
            if continue_burst
                && handled < MAX_EVENTS_PER_FRAME
                && let Ok(peek) = daemon_rx.try_recv()
            {
                let peek_is_burst = matches!(
                    &peek,
                    DaemonInput::Client { msg, .. }
                        if msg.to_term_event().as_ref().is_some_and(is_burst_event)
                );
                if peek_is_burst {
                    next = Some(peek);
                } else {
                    carried = Some(peek);
                }
            }
        }

        if last_tick.elapsed() >= Duration::from_millis(100) {
            if app.tick() {
                dirty = true;
            }
            last_tick = Instant::now();
        }
        if attached.is_some() && !dirty && last_idle_refresh.elapsed() >= Duration::from_secs(30) {
            dirty = true;
        }
    }
    app.shutdown();
    Ok(0)
}

/// Upper bound on queued events applied between two draws.
const MAX_EVENTS_PER_FRAME: usize = 256;

/// Mouse scroll/move/drag events: cheap state updates that arrive in bursts
/// and can share one redraw.
fn is_burst_event(ev: &TermEvent) -> bool {
    matches!(
        ev,
        TermEvent::Mouse(m) if matches!(
            m.kind,
            MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::Moved
                | MouseEventKind::Drag(_)
        )
    )
}

type ThreadedRootEntry = (u64, usize, u64, String);

struct ChannelApp {
    state: ChannelState,
    channel_cfg: ChannelConfig,
    keys: ResolvedChannelKeys,
    store: Option<ChannelStore>,
    #[cfg_attr(not(test), allow(dead_code))]
    tx: Sender<RunnerEvent>,
    rx: Receiver<RunnerEvent>,
    bg_tx: Sender<(String, RunnerEvent)>,
    bg_rx: Receiver<(String, RunnerEvent)>,
    bg_channels: BTreeMap<String, ChannelSlot>,
    open_order: Vec<String>,
    last_channel_id: Option<String>,
    archived_channels: Vec<String>,
    dnd: bool,
    dispatches: VecDeque<DispatchItem>,
    next_dispatch_id: u64,
    dispatch_prev_focus: Focus,
    dispatch_hits: Vec<(Rect, u64, DispatchClick)>,
    sidebar_override: Option<bool>,
    sidebar_chan_hits: Vec<(Rect, String)>,
    sidebar_thread_hits: Vec<(Rect, u64)>,
    sidebar_new_hit: Option<Rect>,
    chan_pill_hit: Option<Rect>,
    dnd_hit: Option<Rect>,
    dispatch_badge_hit: Option<Rect>,
    switcher: ChannelSwitcher,
    input_history: Vec<String>,
    history_idx: Option<usize>,
    last_stream_save: Instant,
    focus: Focus,
    main_input: TextInput,
    main_to_thread: bool,
    thread_input: TextInput,
    thread_also_main: bool,
    open_thread: Option<u64>,
    thread_switcher: ThreadSwitcher,
    main_scroll_up: usize,
    thread_scroll_up: usize,
    running: BTreeMap<String, RunningTurn>,
    pending: VecDeque<PendingTurn>,
    notice: Option<(String, Instant)>,
    help: bool,
    prefix_armed: bool,
    stop_picker: bool,
    leave_prompt: Option<LeavePrompt>,
    daemon_mode: bool,
    detach: bool,
    effort: EffortPicker,
    hover: Option<Position>,
    areas: LayoutAreas,
    msg_hits: Vec<(Rect, u64)>,
    /// Click targets that toggle one message's trace: (rect, msg id, and for
    /// the sticky pill which pane to re-anchor: `Some(in_thread)`).
    trace_hits: Vec<(Rect, u64, Option<bool>)>,
    /// Messages whose trace is flipped from the global `tools_expanded` default.
    expanded_traces: HashSet<u64>,
    /// Laid-out message bodies reused across frames, per pane.
    main_bodies: BodyCache,
    thread_bodies: BodyCache,
    /// Cached `reply_counts` keyed by `(channel_id, msg_rev)` to avoid
    /// scanning all messages on every drawn frame.
    reply_counts_cache: (String, u64, HashMap<u64, usize>),
    /// Cached `threaded_roots` keyed by `(channel_id, msg_rev)`.
    threaded_roots_cache: (String, u64, Vec<ThreadedRootEntry>),
    /// After collapsing from the sticky pill, scroll so this message's header
    /// is back at the top: `(in_thread_pane, msg id)`.
    scroll_anchor: Option<(bool, u64)>,
    header_hits: Vec<(Rect, String)>,
    /// `(pill_id, clicked_at)` for brief visual press feedback on header buttons.
    header_flash: Option<(String, Instant)>,
    live_strip_hits: Vec<(Rect, Option<u64>)>,
    thread_post_hit: Option<Rect>,
    thread_close_hit: Option<Rect>,
    checkbox_hit: Option<Rect>,
    /// Highlighted row in the `@mention` suggestion popup.
    mention_sel: usize,
    /// `(focus, char index of '@')` whose popup the user dismissed with Esc.
    mention_dismissed: Option<(Focus, usize)>,
    mention_hits: Vec<(Rect, usize)>,
    slash_sel: usize,
    slash_dismissed: Option<String>,
    slash_hits: Vec<(Rect, usize)>,
    native_cmd_probed: HashSet<String>,
    native_cmd_probing: HashSet<String>,
    perm_queue: VecDeque<PermissionRequest>,
    perm_sel: usize,
    perm_scroll: usize,
    perm_expanded: bool,
    perm_inspect_hit: Option<Rect>,
    perm_hits: Vec<(Rect, PermissionDecision)>,
    inline_prompt_rect: Option<Rect>,
    /// Tools the user chose `[a] Always` for in this channel, scoped per agent
    /// so approving a tool for the writer never leaks to read-only seats.
    always_allowed_tools: HashMap<String, HashSet<String>>,
    /// Live atomic mirror of `state.permission_policy` shared with running turns.
    live_policy: LivePolicy,
    /// Active persistence error banners tracked separately so a successful
    /// workspace save never clears a channel-save failure (and vice versa).
    channel_save_error: Option<(String, Instant)>,
    workspace_save_error: Option<(String, Instant)>,
    /// Set by `/done` -> `q` on the last channel so `shutdown()` does not
    /// re-create an unused channel file that was intentionally deleted.
    skip_active_save_on_shutdown: bool,
    question_queue: VecDeque<QuestionRequest>,
    question_ui: QuestionUiState,
    question_hits: Vec<(Rect, QuestionHit)>,
    dispatch_question_ui: QuestionUiState,
    dispatch_question_id: Option<u64>,
    dispatch_scroll: usize,
    dispatch_perm_expanded: bool,
    tools_expanded: bool,
    pending_open: Option<String>,
    spinner_tick: usize,
    quit: bool,
}

impl ChannelApp {
    fn new(
        state: ChannelState,
        store: Option<ChannelStore>,
        #[cfg_attr(not(test), allow(dead_code))] tx: Sender<RunnerEvent>,
        rx: Receiver<RunnerEvent>,
    ) -> ChannelApp {
        let (bg_tx, bg_rx) = mpsc::channel();
        let mut main_input = TextInput::default();
        if !state.draft.is_empty() {
            main_input.insert_str(&state.draft);
        }
        let open_order = vec![state.id.clone()];
        let live_policy = LivePolicy::new(state.permission_policy);
        ChannelApp {
            state,
            channel_cfg: ChannelConfig::default(),
            keys: ResolvedChannelKeys::from_config(&ChannelKeys::default()),
            store,
            tx,
            rx,
            bg_tx,
            bg_rx,
            bg_channels: BTreeMap::new(),
            open_order,
            last_channel_id: None,
            archived_channels: Vec::new(),
            dnd: false,
            dispatches: VecDeque::new(),
            next_dispatch_id: 1,
            dispatch_prev_focus: Focus::Main,
            dispatch_hits: Vec::new(),
            sidebar_override: None,
            sidebar_chan_hits: Vec::new(),
            sidebar_thread_hits: Vec::new(),
            sidebar_new_hit: None,
            chan_pill_hit: None,
            dnd_hit: None,
            dispatch_badge_hit: None,
            switcher: ChannelSwitcher::default(),
            input_history: Vec::new(),
            history_idx: None,
            last_stream_save: Instant::now(),
            focus: Focus::Main,
            main_input,
            main_to_thread: false,
            thread_input: TextInput::default(),
            thread_also_main: false,
            open_thread: None,
            thread_switcher: ThreadSwitcher::default(),
            main_scroll_up: 0,
            thread_scroll_up: 0,
            running: BTreeMap::new(),
            pending: VecDeque::new(),
            notice: None,
            help: false,
            prefix_armed: false,
            stop_picker: false,
            leave_prompt: None,
            daemon_mode: false,
            detach: false,
            effort: EffortPicker::default(),
            hover: None,
            areas: LayoutAreas::default(),
            msg_hits: Vec::new(),
            trace_hits: Vec::new(),
            expanded_traces: HashSet::new(),
            main_bodies: BodyCache::default(),
            thread_bodies: BodyCache::default(),
            reply_counts_cache: (String::new(), u64::MAX, HashMap::new()),
            threaded_roots_cache: (String::new(), u64::MAX, Vec::new()),
            scroll_anchor: None,
            header_hits: Vec::new(),
            header_flash: None,
            live_strip_hits: Vec::new(),
            thread_post_hit: None,
            thread_close_hit: None,
            checkbox_hit: None,
            mention_sel: 0,
            mention_dismissed: None,
            mention_hits: Vec::new(),
            slash_sel: 0,
            slash_dismissed: None,
            slash_hits: Vec::new(),
            native_cmd_probed: HashSet::new(),
            native_cmd_probing: HashSet::new(),
            perm_queue: VecDeque::new(),
            perm_sel: 0,
            perm_scroll: 0,
            perm_expanded: false,
            perm_inspect_hit: None,
            perm_hits: Vec::new(),
            inline_prompt_rect: None,
            always_allowed_tools: HashMap::new(),
            live_policy,
            channel_save_error: None,
            workspace_save_error: None,
            skip_active_save_on_shutdown: false,
            question_queue: VecDeque::new(),
            question_ui: QuestionUiState::default(),
            question_hits: Vec::new(),
            dispatch_question_ui: QuestionUiState::default(),
            dispatch_question_id: None,
            dispatch_scroll: 0,
            dispatch_perm_expanded: false,
            tools_expanded: false,
            pending_open: None,
            spinner_tick: 0,
            quit: false,
        }
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    pub(super) fn total_running_turns(&self) -> usize {
        self.running.len()
            + self
                .bg_channels
                .values()
                .map(|s| s.running.len())
                .sum::<usize>()
    }

    pub(super) fn request_ctrl_q(&mut self) {
        if self.daemon_mode || self.total_running_turns() > 0 {
            self.leave_prompt = Some(LeavePrompt::QuitOrDetach);
        } else {
            self.quit = true;
        }
    }

    pub(super) fn active_save_error(&self) -> Option<&(String, Instant)> {
        self.channel_save_error
            .as_ref()
            .or(self.workspace_save_error.as_ref())
    }

    fn record_channel_save_result(&mut self, res: Result<()>) {
        match res {
            Ok(()) => self.channel_save_error = None,
            Err(e) => {
                self.channel_save_error = Some((format!("Save failed: {e}"), Instant::now()));
            }
        }
    }

    fn record_workspace_save_result(&mut self, res: Result<()>) {
        match res {
            Ok(()) => self.workspace_save_error = None,
            Err(e) => {
                self.workspace_save_error =
                    Some((format!("Workspace save failed: {e}"), Instant::now()));
            }
        }
    }

    fn save(&mut self) {
        self.state.draft = self.main_input.text.clone();
        let res = self.store.as_ref().map(|store| store.save(&self.state));
        if let Some(res) = res {
            self.record_channel_save_result(res);
        }
    }

    fn save_channel_state(&mut self, st: &ChannelState) {
        let res = self.store.as_ref().map(|store| store.save(st));
        if let Some(res) = res {
            self.record_channel_save_result(res);
        }
    }

    fn save_workspace(&mut self) {
        let ws = WorkspaceManifest {
            version: 1,
            open_channels: self.open_order.clone(),
            active_channel: self.state.id.clone(),
            archived_channels: self.archived_channels.clone(),
            dnd: self.dnd,
        };
        let res = self.store.as_ref().map(|store| store.save_workspace(&ws));
        if let Some(res) = res {
            self.record_workspace_save_result(res);
        }
    }

    fn cached_reply_counts(&mut self) -> &HashMap<u64, usize> {
        if self.reply_counts_cache.0 != self.state.id
            || self.reply_counts_cache.1 != self.state.msg_rev
        {
            self.reply_counts_cache = (
                self.state.id.clone(),
                self.state.msg_rev,
                self.state.reply_counts(),
            );
        }
        &self.reply_counts_cache.2
    }

    fn cached_threaded_roots(&mut self) -> &[ThreadedRootEntry] {
        if self.threaded_roots_cache.0 != self.state.id
            || self.threaded_roots_cache.1 != self.state.msg_rev
        {
            self.threaded_roots_cache = (
                self.state.id.clone(),
                self.state.msg_rev,
                self.state.threaded_roots(),
            );
        }
        &self.threaded_roots_cache.2
    }

    /// Advances periodic timers and returns `true` when the frame needs a redraw.
    fn tick(&mut self) -> bool {
        let mut changed = false;
        let any_running =
            !self.running.is_empty() || self.bg_channels.values().any(|s| !s.running.is_empty());
        if any_running {
            self.spinner_tick = self.spinner_tick.wrapping_add(1);
            changed = true;
        }
        if self
            .channel_save_error
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() >= Duration::from_secs(5))
        {
            self.save();
            changed = true;
        }
        if self
            .workspace_save_error
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() >= Duration::from_secs(5))
        {
            self.save_workspace();
            changed = true;
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() > NOTICE_FOR)
        {
            self.notice = None;
            changed = true;
        }
        if self
            .header_flash
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() > HEADER_FLASH_FOR)
        {
            self.header_flash = None;
            changed = true;
        }
        for slot in self.bg_channels.values_mut() {
            if slot
                .last_done
                .is_some_and(|t| t.elapsed() > RECENT_DONE_FOR)
            {
                slot.last_done = None;
                changed = true;
            }
        }
        let before_running = self.running.len()
            + self
                .bg_channels
                .values()
                .map(|s| s.running.len())
                .sum::<usize>();
        self.pump_all_queues();
        let after_running = self.running.len()
            + self
                .bg_channels
                .values()
                .map(|s| s.running.len())
                .sum::<usize>();
        if after_running != before_running {
            changed = true;
        }
        changed
    }

    fn shutdown(&mut self) {
        self.deny_all_permissions();
        while let Some(d) = self.dispatches.pop_front() {
            if let DispatchKind::Permission(req) = d.kind {
                let _ = req.reply.send(PermissionDecision::Deny);
            }
        }
        for (_, r) in std::mem::take(&mut self.running) {
            if r.pid != 0 {
                unsafe {
                    libc::kill(r.pid as i32, libc::SIGTERM);
                }
            }
        }
        let bg_snapshots: Vec<ChannelState> = self
            .bg_channels
            .values_mut()
            .map(|slot| {
                while let Some(req) = slot.perm_queue.pop_front() {
                    let _ = req.reply.send(PermissionDecision::Deny);
                }
                for (_, r) in std::mem::take(&mut slot.running) {
                    if r.pid != 0 {
                        unsafe {
                            libc::kill(r.pid as i32, libc::SIGTERM);
                        }
                    }
                }
                slot.state.draft = slot.main_input.text.clone();
                slot.state.clone()
            })
            .collect();
        for st in bg_snapshots {
            self.save_channel_state(&st);
        }
        if !self.skip_active_save_on_shutdown {
            self.save();
        }
        self.save_workspace();
    }
}

#[cfg(test)]
mod tests;
