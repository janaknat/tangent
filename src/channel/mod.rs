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
mod persist;
mod prompts;
mod render;
pub mod runner;
mod slash;
pub mod state;
mod timeline;
mod trace;
mod trust;
mod turns;
mod usage;

use self::{
    events::*, input::*, keys::*, markdown::*, prompts::*, render::*, slash::*, trace::*, turns::*,
};
use effort::EffortPicker;
use persist::{PersistOutcome, PersistenceWorker};
use timeline::BodyCache;
use usage::{ProviderUsage, UsageModal};

use crate::config::{
    ChannelConfig, ChannelKeyBase, ChannelKeySpec, ChannelKeys, Config, KeyPreset, MemberKind,
    channel_key_label, parse_channel_key,
};
use crate::util::{ago, now};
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
    AlwaysAllowed, PausedHandoff, PermissionDecision, PermissionRequest, QuestionItem,
    QuestionOption, QuestionReply, QuestionRequest, RunnerEvent, TurnSpec,
};
use state::{
    ChannelState, ChannelStore, CoordinationBarrier, LivePolicy, MemberState, Message,
    PermissionPolicy, PlanEntry, PlanStatus, QueuedMessage, ToolCall, TraceStep, WorkspaceManifest,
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
/// Periodic full-trace flush interval during long turns (runs on the background
/// persistence worker so UI latency stays zero while bounding crash loss).
const STREAM_TRACE_SAVE_EVERY: Duration = Duration::from_secs(30);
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

#[derive(Debug, Clone)]
enum AwayKind {
    Finished(String),
    Error(String),
    NeedsAttention(String),
}

#[derive(Debug, Clone)]
struct AwayEvent {
    channel_id: String,
    channel_name: String,
    member: String,
    kind: AwayKind,
}

#[derive(Debug, Clone)]
struct AwaySummary {
    elapsed_secs: u64,
    events: Vec<AwayEvent>,
    pending_prompts: usize,
    unread_channels: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AnchorSection {
    Head,
    Trace,
    Text,
}

#[derive(Default, Clone)]
struct ScrollPinCtx {
    ctx_key: String,
    /// `(msg_id, section, offset_inside_section)` of the top visible row on the
    /// previous frame so trace folding on the anchored message keeps the exact
    /// line of prose pinned.
    top_anchor: Option<(u64, AnchorSection, usize)>,
    /// Highest message ID present in this pane on the previous frame.
    last_msg_id: u64,
    /// Revision of that latest message (so streaming at bottom raises `new_below`).
    last_msg_rev: u64,
    scroll_up: usize,
    tools_expanded: bool,
    expanded_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScrollTarget {
    Main,
    Thread,
    AgentPane(usize),
}

/// Which end of a message to bring into view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScrollEdge {
    Top,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeavePrompt {
    /// From `Ctrl-Q` or `/exit` on the last channel: detach (if daemon) or quit.
    QuitOrDetach,
    /// From `/done` on the last channel: archive & new, detach (if daemon), or archive & quit.
    DoneLastChannel,
}

/// What a pane in Agent View displays.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PaneFilter {
    /// Unified main channel timeline (all messages).
    All,
    /// Filtered conversation involving one specific agent.
    Member(String),
}

impl PaneFilter {
    fn label(&self) -> String {
        match self {
            PaneFilter::All => "Others".into(),
            PaneFilter::Member(m) => format!("@{m}"),
        }
    }

    fn to_storage_key(&self) -> String {
        match self {
            PaneFilter::All => "all".into(),
            PaneFilter::Member(m) => m.clone(),
        }
    }
}

fn restore_agent_panes_from(state: &ChannelState, raw_list: &[String]) -> Vec<AgentPane> {
    let mut filters: Vec<PaneFilter> = Vec::new();
    for raw in raw_list {
        let key = raw.trim().trim_start_matches('@');
        if key.is_empty() {
            continue;
        }
        let filter = if key.eq_ignore_ascii_case("all")
            || key.eq_ignore_ascii_case("main")
            || key.eq_ignore_ascii_case("others")
        {
            PaneFilter::All
        } else if let Some(m) = state
            .active_members()
            .into_iter()
            .find(|m| m.name.eq_ignore_ascii_case(key))
        {
            PaneFilter::Member(m.name.clone())
        } else {
            continue;
        };
        if !filters.contains(&filter) {
            filters.push(filter);
        }
    }
    if filters.len() < 2 {
        return Vec::new();
    }
    filters.into_iter().map(AgentPane::new).collect()
}

fn restore_agent_panes(state: &ChannelState) -> Vec<AgentPane> {
    restore_agent_panes_from(state, &state.agent_panes)
}

fn restore_last_agent_view(state: &ChannelState) -> Option<SavedAgentView> {
    let panes = restore_agent_panes_from(state, &state.last_agent_panes);
    if panes.len() < 2 {
        return None;
    }
    let active_pane = default_active_agent_pane(&panes);
    Some(SavedAgentView {
        panes: panes.into_iter().map(|p| p.save()).collect(),
        active_pane,
    })
}

fn default_active_agent_pane(panes: &[AgentPane]) -> usize {
    panes
        .iter()
        .position(|p| matches!(p.filter, PaneFilter::Member(_)))
        .unwrap_or(0)
}

struct AgentPane {
    filter: PaneFilter,
    scroll_up: usize,
    last_scroll_ctx: ScrollPinCtx,
    new_below: bool,
    jump_bottom_hit: Option<Rect>,
    expanded_traces: HashSet<u64>,
    bodies: BodyCache,
    header_rect: Rect,
    filter_hit: Option<Rect>,
    close_hit: Option<Rect>,
    msgs_rect: Rect,
}

impl AgentPane {
    fn new(filter: PaneFilter) -> Self {
        AgentPane {
            filter,
            scroll_up: 0,
            last_scroll_ctx: ScrollPinCtx::default(),
            new_below: false,
            jump_bottom_hit: None,
            expanded_traces: HashSet::new(),
            bodies: BodyCache::default(),
            header_rect: Rect::default(),
            filter_hit: None,
            close_hit: None,
            msgs_rect: Rect::default(),
        }
    }

    fn save(&self) -> SavedAgentPane {
        SavedAgentPane {
            filter: self.filter.clone(),
            scroll_up: self.scroll_up,
            last_scroll_ctx: self.last_scroll_ctx.clone(),
            new_below: self.new_below,
            expanded_traces: self.expanded_traces.clone(),
        }
    }

    fn restore(s: SavedAgentPane) -> Self {
        let mut pane = AgentPane::new(s.filter);
        pane.scroll_up = s.scroll_up;
        pane.last_scroll_ctx = s.last_scroll_ctx;
        pane.new_below = s.new_below;
        pane.expanded_traces = s.expanded_traces;
        pane
    }
}

struct SavedAgentPane {
    filter: PaneFilter,
    scroll_up: usize,
    last_scroll_ctx: ScrollPinCtx,
    new_below: bool,
    expanded_traces: HashSet<u64>,
}

struct SavedAgentView {
    panes: Vec<SavedAgentPane>,
    active_pane: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetPickerAction {
    Member(String),
    All,
    ModeLast,
    ModeAlways,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MsgAction {
    OpenThread(u64),
    OpenAgentView(String, Option<u64>),
}

#[derive(Debug, Clone)]
struct MsgActionHit {
    rect: Rect,
    target_id: u64,
    msg_id: Option<u64>,
    agent: Option<String>,
    replies: usize,
    direct_thread_only: bool,
}

#[derive(Debug, Clone)]
struct MsgActionMenu {
    anchor: Rect,
    actions: Vec<(String, MsgAction)>,
    sel: usize,
}

struct RunningTurn {
    pid: u32,
    steer: Option<Sender<String>>,
    msg_id: u64,
    can_write: bool,
    /// True if this turn launched with CLI-level permission bypass (`yolo` /
    /// `yolo-all` on the writer seat), which cannot be revoked mid-turn.
    bypass_launched: bool,
    tool: Option<String>,
    thinking: bool,
    compacting: bool,
    had_session: bool,
    after_step: bool,
    started: Instant,
    thread_root: Option<u64>,
    also_main: bool,
    barrier_id: Option<u64>,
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
    /// Coordination barrier ID if this turn belongs to a multi-agent fan-out
    /// (`/review`, `/assign`, or 2+ `@mention` handoff).
    barrier_id: Option<u64>,
}

struct ChannelSlot {
    state: ChannelState,
    main_input: TextInput,
    main_to_thread: bool,
    thread_input: TextInput,
    thread_also_main: bool,
    open_thread: Option<u64>,
    agent_panes: Vec<SavedAgentPane>,
    last_agent_view: Option<SavedAgentView>,
    hidden_agent_unread: HashSet<String>,
    main_scroll_up: usize,
    thread_scroll_up: usize,
    main_last_scroll_ctx: ScrollPinCtx,
    thread_last_scroll_ctx: ScrollPinCtx,
    main_new_below: bool,
    thread_new_below: bool,
    running: BTreeMap<String, RunningTurn>,
    pending: VecDeque<PendingTurn>,
    perm_queue: VecDeque<PermissionRequest>,
    question_queue: VecDeque<QuestionRequest>,
    always_allowed: AlwaysAllowed,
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
        let agent_panes: Vec<SavedAgentPane> = restore_agent_panes(&state)
            .into_iter()
            .map(|p| p.save())
            .collect();
        let last_agent_view = if agent_panes.is_empty() {
            restore_last_agent_view(&state)
        } else {
            None
        };
        let live_policy = LivePolicy::new(state.permission_policy);
        ChannelSlot {
            state,
            main_input,
            main_to_thread: false,
            thread_input: TextInput::default(),
            thread_also_main: false,
            open_thread: None,
            agent_panes,
            last_agent_view,
            hidden_agent_unread: HashSet::new(),
            main_scroll_up: 0,
            thread_scroll_up: 0,
            main_last_scroll_ctx: ScrollPinCtx::default(),
            thread_last_scroll_ctx: ScrollPinCtx::default(),
            main_new_below: false,
            thread_new_below: false,
            running: BTreeMap::new(),
            pending: VecDeque::new(),
            perm_queue: VecDeque::new(),
            question_queue: VecDeque::new(),
            always_allowed: AlwaysAllowed::default(),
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

fn resolve_editor_command() -> (String, Vec<String>) {
    let raw = std::env::var("VISUAL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "vi".into());
    let mut parts = raw.split_whitespace();
    let prog = parts.next().unwrap_or("vi").to_string();
    let args = parts.map(str::to_string).collect();
    (prog, args)
}

fn open_prompt_editor_sync(path: &std::path::Path, cwd: &str) -> Result<()> {
    let (prog, mut args) = resolve_editor_command();
    args.push(path.to_string_lossy().into_owned());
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
        Ok(s) if s.success() => Ok(()),
        Ok(s) => anyhow::bail!("editor `{prog}` exited with {}", s.code().unwrap_or(-1)),
        Err(e) => Err(e).with_context(|| format!("launching editor `{prog}`")),
    }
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

/// Start of the welcome shown when no agent CLI is installed yet.
const NO_CLI_WELCOME: &str = "Tangent couldn't find any of the agent CLIs it works with.";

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
    let text = if st.has_installed_cli() {
        format!(
            "Welcome to #{name} ({}). Active team: {roster}.\n\
             Unmentioned messages go to {}. Type @ for mentions or / for commands.",
            st.id,
            st.default_label()
        )
    } else {
        format!(
            "{NO_CLI_WELCOME}\n\
             Install at least one, run it once to sign in, then `/quit` and start tangent again:\n\
             - Claude Code (`claude`): https://code.claude.com/docs/en/setup\n\
             - Antigravity (`agy`): https://antigravity.google/docs/getting-started?tab=cli\n\
             - Codex (`codex`): https://developers.openai.com/codex/cli\n\
             `/doctor` shows what tangent found."
        )
    };
    st.push_message("system", "", text, None, false, false);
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
    let mut sidebar_override: Option<bool> = None;

    // Always load workspace metadata first so archived_channels, dnd,
    // sidebar_override, and open_channels survive both `--resume <id>` and
    // an empty `open_channels` list (e.g. after `/done` -> `q` on the last open channel).
    let mut all_open: Vec<ChannelState> = Vec::new();
    let mut active_id_from_ws: Option<String> = None;
    if let Some(s) = &store
        && let Ok(Some(ws)) = s.load_workspace()
    {
        dnd = ws.dnd;
        sidebar_override = ws.sidebar_override;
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
    // Agents were installed since the "no CLIs" welcome: start over with them.
    if let [only] = st.messages.as_slice()
        && only.text.starts_with(NO_CLI_WELCOME)
        && st.has_installed_cli()
    {
        st.messages.clear();
        pruned_seats = st.prune_missing_clis();
    }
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
    app.sidebar_override = sidebar_override;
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
            "Skipped {skipped}: CLI not found (/doctor for details, /add to add it later)"
        ));
    }
    app.save();
    app.save_workspace();
    Ok(app)
}

fn bootstrap_app(cfg: Config, opts: Options, daemon_mode: bool) -> Result<ChannelApp> {
    let mut app = bootstrap_app_with_store(cfg, opts, daemon_mode, ChannelStore::locate().ok())?;
    if let Some(dir) = crate::util::state_dir() {
        app.trust = trust::FolderTrust::load(dir.join("trusted-folders.json"));
    }
    Ok(app)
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
        if let Some((focus, path)) = app.pending_editor.take() {
            let cwd = app.state.effective_cwd();
            match open_prompt_editor_sync(&path, &cwd) {
                Ok(()) => app.finish_external_editor(focus, &path),
                Err(e) => {
                    let _ = std::fs::remove_file(&path);
                    app.say(format!("{e:#}"));
                }
            }
            terminal.clear()?;
            dirty = true;
        }
        if !app.pending_raw_ansi.is_empty() {
            use std::io::Write;
            let mut stdout = std::io::stdout();
            for seq in app.pending_raw_ansi.drain(..) {
                let _ = stdout.write_all(&seq);
            }
            let _ = stdout.flush();
        }
        for text in app.pending_copies.drain(..) {
            let _ = crate::util::copy_to_clipboard(&text, &mut std::io::stdout());
        }
        if app.quit {
            break;
        }
        if dirty {
            terminal.draw(|f| app.draw(f))?;
            dirty = false;
            last_idle_refresh = Instant::now();
        }

        let any_running = !app.running.is_empty()
            || app.bg_channels.values().any(|s| !s.running.is_empty())
            || !app.usage.pending.is_empty();
        let timeout = if any_running || app.header_flash.is_some() {
            Duration::from_millis(60)
        } else {
            Duration::from_millis(250)
        };
        let mut next = carried.take();
        if next.is_none() && event::poll(timeout)? {
            next = Some(event::read()?);
        }
        // A trackpad flick or fast typing burst queues dozens of events; apply
        // consecutive burst events before the next draw instead of redrawing per event.
        let mut handled = 0;
        while let Some(ev) = next.take() {
            let mouse_burst = is_mouse_burst_event(&ev);
            let key_burst = app.can_batch_printable_keys() && is_printable_key_event(&ev);
            app.on_event(ev);
            dirty = true;
            handled += 1;
            if (!mouse_burst && !key_burst)
                || handled >= MAX_EVENTS_PER_FRAME
                || !event::poll(Duration::ZERO)?
            {
                break;
            }
            let ev = event::read()?;
            let same_burst = (mouse_burst && is_mouse_burst_event(&ev))
                || (key_burst && app.can_batch_printable_keys() && is_printable_key_event(&ev));
            if same_burst {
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
    app.shutdown_and_report()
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
    app.client_attached = false;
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
        if let Some((focus, path)) = app.pending_editor.take() {
            if let Some(client) = attached.as_mut() {
                let (prog, mut args) = resolve_editor_command();
                args.push(path.to_string_lossy().into_owned());
                let cwd = app.state.effective_cwd();
                if client.writer.send_json(ServerMsg::OpenNative {
                    member: "editor".into(),
                    prog,
                    args,
                    cwd,
                }) {
                    client.in_native_open = true;
                    app.active_editor = Some((focus, path));
                } else {
                    let _ = std::fs::remove_file(&path);
                    attached = None;
                    app.client_attached = false;
                }
            } else {
                let _ = std::fs::remove_file(&path);
                app.say("Attach a terminal before opening $EDITOR");
            }
        }
        if !app.pending_raw_ansi.is_empty() {
            let seqs = std::mem::take(&mut app.pending_raw_ansi);
            if let Some(client) = attached.as_ref()
                && !client.in_native_open
            {
                for seq in seqs {
                    if !client.writer.send_ansi(seq) {
                        attached = None;
                        app.client_attached = false;
                        break;
                    }
                }
            }
        }
        for text in std::mem::take(&mut app.pending_copies) {
            if let Some(client) = attached.as_ref()
                && !client.writer.send_json(ServerMsg::Copy { text })
            {
                attached = None;
                app.client_attached = false;
            }
        }
        if app.detach {
            app.detach = false;
            app.leave_prompt = None;
            app.discard_active_editor();
            app.on_client_detached();
            if let Some(client) = attached.take() {
                client.writer.finish_with(ServerMsg::Detached {
                    reason:
                        "Detached — run `tangent` to reattach, or `tangent kill-server` to stop"
                            .into(),
                });
            }
        }
        if app.quit {
            app.discard_active_editor();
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
                    app.on_client_detached();
                }
            }
            dirty = false;
            last_idle_refresh = Instant::now();
        }

        let any_running = !app.running.is_empty()
            || app.bg_channels.values().any(|s| !s.running.is_empty())
            || !app.usage.pending.is_empty();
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
            let mut mouse_burst = false;
            let mut key_burst = false;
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
                        app.discard_active_editor();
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
                    app.on_client_attached();
                    dirty = true;
                }
                DaemonInput::Disconnect { client_id } => {
                    if attached.as_ref().is_some_and(|c| c.id == client_id) {
                        attached = None;
                        app.discard_active_editor();
                        app.on_client_detached();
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
                            ok,
                            cols,
                            rows,
                        } => {
                            if let Some(c) = attached.as_mut() {
                                c.in_native_open = false;
                            }
                            if let Some((focus, path)) = app.active_editor.take() {
                                if ok {
                                    app.finish_external_editor(focus, &path);
                                } else {
                                    let _ = std::fs::remove_file(&path);
                                    app.say(format!("Editor aborted ({message})"));
                                }
                            } else {
                                app.say(message);
                            }
                            let cols = cols.max(1);
                            let rows = rows.max(1);
                            terminal.backend_mut().set_size(cols, rows);
                            let _ = terminal.resize(Rect::new(0, 0, cols, rows));
                            let _ = terminal.clear();
                            dirty = true;
                        }
                        other => {
                            if let Some(tev) = other.to_term_event() {
                                mouse_burst = is_mouse_burst_event(&tev);
                                key_burst =
                                    app.can_batch_printable_keys() && is_printable_key_event(&tev);
                                app.on_event(tev);
                                dirty = true;
                            }
                        }
                    }
                }
            }
            handled += 1;
            if (mouse_burst || key_burst)
                && handled < MAX_EVENTS_PER_FRAME
                && let Ok(peek) = daemon_rx.try_recv()
            {
                let peek_same_burst = matches!(
                    &peek,
                    DaemonInput::Client { msg, .. }
                        if msg.to_term_event().as_ref().is_some_and(|tev| {
                            (mouse_burst && is_mouse_burst_event(tev))
                                || (key_burst
                                    && app.can_batch_printable_keys()
                                    && is_printable_key_event(tev))
                        })
                );
                if peek_same_burst {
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
    finish_daemon(&mut app, attached.map(|c| c.writer))
}

/// Saves everything, then tells the attached client whether that worked.
fn finish_daemon(app: &mut ChannelApp, client: Option<crate::daemon::ClientWriter>) -> Result<i32> {
    let result = app.shutdown_and_report();
    if let Some(client) = client {
        client.finish_and_wait(crate::daemon::ServerMsg::Shutdown {
            error: result.as_ref().err().map(|e| format!("{e:#}")),
        });
    }
    result
}

/// Upper bound on queued events applied between two draws.
const MAX_EVENTS_PER_FRAME: usize = 256;

/// Mouse scroll/move/drag events: cheap state updates that arrive in bursts
/// and can share one redraw.
fn is_mouse_burst_event(ev: &TermEvent) -> bool {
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

/// Printable character keystrokes (without Ctrl/Alt) that can safely share one
/// redraw when typing in a text input, while keeping Enter/Tab/Esc/Ctrl/mouse
/// clicks as redraw boundaries.
fn is_printable_key_event(ev: &TermEvent) -> bool {
    matches!(
        ev,
        TermEvent::Key(k)
            if matches!(k.code, KeyCode::Char(_))
                && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    )
}

type ThreadedRootEntry = (u64, usize, u64, String);

struct ChannelApp {
    state: ChannelState,
    channel_cfg: ChannelConfig,
    keys: ResolvedChannelKeys,
    store: Option<ChannelStore>,
    persist: Option<PersistenceWorker>,
    persist_rx: Receiver<PersistOutcome>,
    failed_save_channels: HashSet<String>,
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
    chan_pill_hit: Option<Rect>,
    dnd_hit: Option<Rect>,
    dispatch_badge_hit: Option<Rect>,
    switcher: ChannelSwitcher,
    input_history: Vec<String>,
    history_idx: Option<usize>,
    last_stream_save_by_channel: HashMap<String, Instant>,
    last_trace_save_by_channel: HashMap<String, Instant>,
    focus: Focus,
    main_input: TextInput,
    main_to_thread: bool,
    thread_input: TextInput,
    thread_also_main: bool,
    open_thread: Option<u64>,
    thread_switcher: ThreadSwitcher,
    main_scroll_up: usize,
    thread_scroll_up: usize,
    main_last_scroll_ctx: ScrollPinCtx,
    thread_last_scroll_ctx: ScrollPinCtx,
    main_new_below: bool,
    thread_new_below: bool,
    main_jump_bottom_hit: Option<Rect>,
    thread_jump_bottom_hit: Option<Rect>,
    /// Non-empty (>= 2 panes) when Agent View split is active. Mutually
    /// exclusive with `open_thread`.
    agent_panes: Vec<AgentPane>,
    /// Last closed/toggled Agent View split snapshot (for instant `Ctrl-S` restore).
    last_agent_view: Option<SavedAgentView>,
    /// Focused pane index in `agent_panes` (for `Tab`, `PageUp`/`PageDown`, `Ctrl-↓`).
    active_agent_pane: usize,
    /// Agents that posted while hidden from Agent View (when `Main` is replaced
    /// by 2+ specific agent panes), shown as a `•` badge on their header pill.
    hidden_agent_unread: HashSet<String>,
    /// `(pane_idx, selected_row)` when a pane's `[▾]` agent-filter dropdown is open.
    pane_filter_picker: Option<(usize, usize)>,
    pane_filter_picker_hits: Vec<(Rect, PaneFilter)>,
    /// Clickable rect for the main prompt target prefix (` → gemini (last) ▾ > `).
    prompt_target_hit: Option<Rect>,
    /// Clickable rect for the prompt divider's `effort: … ▾` pill.
    prompt_effort_hit: Option<Rect>,
    /// Highlighted row when the 1-key prompt Target Picker is open.
    target_picker: Option<usize>,
    target_picker_hits: Vec<(Rect, TargetPickerAction)>,
    running: BTreeMap<String, RunningTurn>,
    pending: VecDeque<PendingTurn>,
    notice: Option<(String, Instant)>,
    help: bool,
    /// First visible help line; clamped to the overlay's height when drawn.
    help_scroll: usize,
    prefix_armed: bool,
    trust: trust::FolderTrust,
    /// Folder whose trust card was answered "Not now".
    trust_declined: Option<String>,
    /// Clickable trust card choices (`true` trusts the folder).
    trust_hits: Vec<(Rect, bool)>,
    stop_picker: bool,
    mode_picker: Option<usize>,
    mode_picker_hits: Vec<(Rect, PermissionPolicy)>,
    leave_prompt: Option<LeavePrompt>,
    daemon_mode: bool,
    detach: bool,
    effort: EffortPicker,
    usage: UsageModal,
    usage_tx: Sender<(String, ProviderUsage)>,
    usage_rx: Receiver<(String, ProviderUsage)>,
    hover: Option<Position>,
    areas: LayoutAreas,
    /// Clickable top-right hover action pills on messages (never full-body traps).
    msg_action_hits: Vec<MsgActionHit>,
    msg_action_menu: Option<MsgActionMenu>,
    msg_action_menu_hits: Vec<(Rect, MsgAction)>,
    /// Click targets that toggle one message's trace: (rect, msg id, pane target, reanchor).
    trace_hits: Vec<(Rect, u64, ScrollTarget, bool)>,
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
    /// Cached filtered message indices for Agent View panes keyed by
    /// `(channel_id, msg_rev, filter_key)` so redraws don't rescan history.
    agent_filter_cache: (String, u64, HashMap<String, Vec<usize>>),
    /// Scrolls a pane to this message on the next draw.
    scroll_anchor: Option<(ScrollTarget, u64, ScrollEdge)>,
    header_hits: Vec<(Rect, String)>,
    /// `(pill_id, clicked_at)` for brief visual press feedback on header buttons.
    header_flash: Option<(String, Instant)>,
    /// Running agents in the footer; a click jumps to what each is writing.
    running_hits: Vec<(Rect, String)>,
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
    always_allowed: AlwaysAllowed,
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
    pending_editor: Option<(Focus, PathBuf)>,
    active_editor: Option<(Focus, PathBuf)>,
    pending_raw_ansi: Vec<Vec<u8>>,
    /// Text from `/copy`, for whichever process owns the terminal.
    pending_copies: Vec<String>,
    client_attached: bool,
    away_since: Option<u64>,
    away_events: Vec<AwayEvent>,
    away_summary: Option<AwaySummary>,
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
        let (persist_tx, persist_rx) = mpsc::channel();
        let (usage_tx, usage_rx) = mpsc::channel();
        let persist = store
            .as_ref()
            .map(|s| PersistenceWorker::spawn(s.clone(), persist_tx));
        let mut main_input = TextInput::default();
        if !state.draft.is_empty() {
            main_input.insert_str(&state.draft);
        }
        let open_order = vec![state.id.clone()];
        let agent_panes = restore_agent_panes(&state);
        let last_agent_view = if agent_panes.is_empty() {
            restore_last_agent_view(&state)
        } else {
            None
        };
        let active_agent_pane = default_active_agent_pane(&agent_panes);
        let live_policy = LivePolicy::new(state.permission_policy);
        ChannelApp {
            state,
            channel_cfg: ChannelConfig::default(),
            keys: ResolvedChannelKeys::from_config(&ChannelKeys::default()),
            store,
            persist,
            persist_rx,
            failed_save_channels: HashSet::new(),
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
            chan_pill_hit: None,
            dnd_hit: None,
            dispatch_badge_hit: None,
            switcher: ChannelSwitcher::default(),
            input_history: Vec::new(),
            history_idx: None,
            last_stream_save_by_channel: HashMap::new(),
            last_trace_save_by_channel: HashMap::new(),
            focus: Focus::Main,
            main_input,
            main_to_thread: false,
            thread_input: TextInput::default(),
            thread_also_main: false,
            open_thread: None,
            thread_switcher: ThreadSwitcher::default(),
            main_scroll_up: 0,
            thread_scroll_up: 0,
            main_last_scroll_ctx: ScrollPinCtx::default(),
            thread_last_scroll_ctx: ScrollPinCtx::default(),
            main_new_below: false,
            thread_new_below: false,
            main_jump_bottom_hit: None,
            thread_jump_bottom_hit: None,
            agent_panes,
            last_agent_view,
            active_agent_pane,
            hidden_agent_unread: HashSet::new(),
            pane_filter_picker: None,
            pane_filter_picker_hits: Vec::new(),
            prompt_target_hit: None,
            prompt_effort_hit: None,
            target_picker: None,
            target_picker_hits: Vec::new(),
            running: BTreeMap::new(),
            pending: VecDeque::new(),
            notice: None,
            help: false,
            help_scroll: 0,
            prefix_armed: false,
            #[cfg(not(test))]
            trust: trust::FolderTrust::default(),
            #[cfg(test)]
            trust: trust::FolderTrust::everywhere(),
            trust_declined: None,
            trust_hits: Vec::new(),
            stop_picker: false,
            mode_picker: None,
            mode_picker_hits: Vec::new(),
            leave_prompt: None,
            daemon_mode: false,
            detach: false,
            effort: EffortPicker::default(),
            usage: UsageModal::default(),
            usage_tx,
            usage_rx,
            hover: Option::None,
            areas: LayoutAreas::default(),
            msg_action_hits: Vec::new(),
            msg_action_menu: None,
            msg_action_menu_hits: Vec::new(),
            trace_hits: Vec::new(),
            expanded_traces: HashSet::new(),
            main_bodies: BodyCache::default(),
            thread_bodies: BodyCache::default(),
            reply_counts_cache: (String::new(), u64::MAX, HashMap::new()),
            threaded_roots_cache: (String::new(), u64::MAX, Vec::new()),
            agent_filter_cache: (String::new(), u64::MAX, HashMap::new()),
            scroll_anchor: None,
            header_hits: Vec::new(),
            header_flash: None,
            running_hits: Vec::new(),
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
            always_allowed: AlwaysAllowed::default(),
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
            pending_editor: None,
            active_editor: None,
            pending_raw_ansi: Vec::new(),
            pending_copies: Vec::new(),
            client_attached: true,
            away_since: None,
            away_events: Vec::new(),
            away_summary: None,
            spinner_tick: 0,
            quit: false,
        }
    }

    pub(super) fn on_client_detached(&mut self) {
        if self.client_attached {
            self.client_attached = false;
            self.away_since = Some(now());
            self.away_events.clear();
            self.away_summary = None;
        }
    }

    pub(super) fn record_away_event(
        &mut self,
        channel_id: String,
        channel_name: String,
        member: String,
        kind: AwayKind,
    ) {
        if self.away_events.len() < 40 {
            self.away_events.push(AwayEvent {
                channel_id,
                channel_name,
                member,
                kind,
            });
        }
    }

    pub(super) fn on_client_attached(&mut self) {
        let was_detached = !self.client_attached;
        self.client_attached = true;
        let elapsed_secs = self
            .away_since
            .take()
            .map(|t| now().saturating_sub(t))
            .unwrap_or(0);
        let events = std::mem::take(&mut self.away_events);
        if !was_detached {
            return;
        }
        let pending_prompts = self.perm_queue.len()
            + self.question_queue.len()
            + self
                .dispatches
                .iter()
                .filter(|d| !matches!(d.kind, DispatchKind::Error { .. }))
                .count();
        let mut unread_channels = usize::from(self.state.has_unread());
        unread_channels += self
            .bg_channels
            .values()
            .filter(|s| s.state.has_unread())
            .count();
        if !events.is_empty() {
            self.away_summary = Some(AwaySummary {
                elapsed_secs,
                events,
                pending_prompts,
                unread_channels,
            });
        } else if self.state.has_unread() {
            self.state.mark_read();
        }
    }

    pub(super) fn dismiss_away_summary(&mut self, jump: bool) {
        let summary = self.away_summary.take();
        self.state.mark_read();
        self.save();
        if !jump {
            return;
        }
        if !self.perm_queue.is_empty() || !self.question_queue.is_empty() {
            return;
        }
        if !self.dispatches.is_empty() {
            self.open_dispatch_modal();
            return;
        }
        if let Some(s) = summary
            && let Some(ev) = s.events.iter().find(|e| {
                e.channel_id != self.state.id && self.bg_channels.contains_key(&e.channel_id)
            })
        {
            self.switch_channel(&ev.channel_id);
        }
    }

    pub(super) fn discard_active_editor(&mut self) {
        if let Some((_, path)) = self.active_editor.take() {
            let _ = std::fs::remove_file(&path);
        }
        if let Some((_, path)) = self.pending_editor.take() {
            let _ = std::fs::remove_file(&path);
        }
    }

    pub(super) fn notify_user(&mut self, event: &str, channel: &str, member: &str, summary: &str) {
        if self.dnd {
            return;
        }
        if self.channel_cfg.notifications.terminal && self.client_attached {
            let sanitize = |s: &str, max: usize| -> String {
                crate::util::quote(s, max)
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect()
            };
            let ch = sanitize(channel, 32);
            let who = sanitize(member, 32);
            let body = sanitize(summary, 96);
            let seq = format!("\x1b]9;tangent ({ch}): @{who} {body}\x07");
            self.pending_raw_ansi.push(seq.into_bytes());
        }
        if let Some((prog, args)) = self.channel_cfg.notifications.command.split_first()
            && !prog.trim().is_empty()
        {
            let prog = prog.clone();
            let args = args.to_vec();
            let event = event.to_string();
            let channel = channel.to_string();
            let member = member.to_string();
            let summary = summary.to_string();
            // Spawn & wait on a detached helper thread so notification child
            // processes are always reaped (zero zombies).
            std::thread::spawn(move || {
                if let Ok(mut child) = Command::new(&prog)
                    .args(&args)
                    .env("TANGENT_EVENT", event)
                    .env("TANGENT_CHANNEL", channel)
                    .env("TANGENT_MEMBER", member)
                    .env("TANGENT_SUMMARY", summary)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    let _ = child.wait();
                }
            });
        }
    }

    pub(super) fn request_external_editor(&mut self) {
        let focus = self.focus;
        let text = match focus {
            Focus::Main => self.main_input.text.clone(),
            Focus::Thread => self.thread_input.text.clone(),
            Focus::Dispatch => return,
        };
        let path =
            std::env::temp_dir().join(format!("{}.md", crate::util::fresh_id("tangent-edit")));
        #[cfg(unix)]
        let write_res = {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)
                .and_then(|mut f| f.write_all(text.as_bytes()))
        };
        if let Err(e) = write_res {
            self.say(format!("Couldn't open temp file for $EDITOR: {e}"));
            return;
        }
        self.pending_editor = Some((focus, path));
    }

    pub(super) fn finish_external_editor(&mut self, focus: Focus, path: &std::path::Path) {
        let edited = std::fs::read_to_string(path);
        let _ = std::fs::remove_file(path);
        match edited {
            Ok(raw) => {
                // Trim the single trailing newline most editors add on save.
                let trimmed = raw
                    .strip_suffix("\r\n")
                    .or_else(|| raw.strip_suffix('\n'))
                    .unwrap_or(&raw);
                let input = match focus {
                    Focus::Main | Focus::Dispatch => &mut self.main_input,
                    Focus::Thread => &mut self.thread_input,
                };
                input.clear();
                input.insert_str(trimmed);
                let is_empty = input.text.is_empty();
                let lines = input.text.lines().count();
                self.history_idx = None;
                self.say(if is_empty {
                    "Cleared prompt from $EDITOR".into()
                } else {
                    format!(
                        "Loaded prompt from $EDITOR ({lines} line{})",
                        if lines == 1 { "" } else { "s" }
                    )
                });
            }
            Err(e) => self.say(format!("Couldn't read edited prompt: {e}")),
        }
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    pub(super) fn jump_to_latest(&mut self, in_thread: bool) {
        if in_thread {
            self.thread_scroll_up = 0;
            self.thread_new_below = false;
        } else if !self.agent_panes.is_empty() {
            let idx = self.active_agent_pane.min(self.agent_panes.len() - 1);
            self.jump_agent_pane_to_latest(idx);
        } else {
            self.main_scroll_up = 0;
            self.main_new_below = false;
        }
    }

    pub(super) fn jump_agent_pane_to_latest(&mut self, idx: usize) {
        if let Some(p) = self.agent_panes.get_mut(idx) {
            p.scroll_up = 0;
            p.new_below = false;
        }
    }

    fn snapshot_last_agent_view(&mut self) {
        if self.agent_panes.len() >= 2 {
            self.last_agent_view = Some(SavedAgentView {
                panes: self.agent_panes.iter().map(AgentPane::save).collect(),
                active_pane: self
                    .active_agent_pane
                    .min(self.agent_panes.len().saturating_sub(1)),
            });
        }
    }

    /// Opens a side thread and exits Agent View (mutually exclusive).
    pub(super) fn open_thread_pane(&mut self, root_id: u64) {
        let had_panes = !self.agent_panes.is_empty();
        self.snapshot_last_agent_view();
        self.agent_panes.clear();
        self.active_agent_pane = 0;
        self.pane_filter_picker = None;
        self.msg_action_menu = None;
        self.open_thread = Some(root_id);
        self.focus = Focus::Thread;
        self.thread_scroll_up = 0;
        if had_panes {
            self.save();
        }
    }

    pub(super) fn open_msg_action_menu(&mut self, hit: MsgActionHit) {
        if hit.direct_thread_only {
            self.open_thread_pane(hit.target_id);
            return;
        }
        let thread_label = if hit.replies == 1 {
            "↳ Open thread (1 reply)".to_string()
        } else if hit.replies > 1 {
            format!("↳ Open thread ({} replies)", hit.replies)
        } else {
            "↳ Open thread".to_string()
        };
        let mut actions = vec![(thread_label, MsgAction::OpenThread(hit.target_id))];
        if let Some(agent) = hit.agent {
            actions.push((
                format!("◫ Open @{agent} in Agent View"),
                MsgAction::OpenAgentView(agent, hit.msg_id),
            ));
        }
        self.mode_picker = None;
        self.target_picker = None;
        self.pane_filter_picker = None;
        self.msg_action_menu = Some(MsgActionMenu {
            anchor: hit.rect,
            actions,
            sel: 0,
        });
    }

    pub(super) fn apply_msg_action(&mut self, action: MsgAction) {
        self.msg_action_menu = None;
        match action {
            MsgAction::OpenThread(id) => self.open_thread_pane(id),
            MsgAction::OpenAgentView(agent, anchor_msg_id) => {
                // Ensure `@agent` is visible in Agent View (don't toggle it off
                // if already open; focus it and scroll straight to the clicked message).
                let vis = self
                    .agent_panes
                    .len()
                    .min(self.max_agent_panes_allowed().max(1));
                let already_visible = self.agent_panes[..vis]
                    .iter()
                    .position(|p| matches!(&p.filter, PaneFilter::Member(m) if m == &agent));
                if let Some(idx) = already_visible {
                    self.active_agent_pane = idx;
                } else {
                    self.open_or_toggle_agent_pane(&agent);
                }
                if let Some(mid) = anchor_msg_id
                    && let Some(idx) = self
                        .agent_panes
                        .iter()
                        .position(|p| matches!(&p.filter, PaneFilter::Member(m) if m == &agent))
                {
                    self.active_agent_pane = idx;
                    self.scroll_anchor = Some((ScrollTarget::AgentPane(idx), mid, ScrollEdge::Top));
                }
            }
        }
    }

    pub(super) fn max_agent_panes_allowed(&self) -> usize {
        let cfg_max = self.channel_cfg.max_agent_panes.clamp(2, 6);
        // Use the full body width (header minus optional sidebar), NOT
        // `areas.main_msgs.width`, which shrinks while a side thread is open.
        let body_w = self
            .areas
            .header
            .width
            .saturating_sub(self.areas.sidebar.map_or(0, |s| s.width + 1));
        if body_w == 0 {
            return cfg_max;
        }
        let fit = if body_w < 64 {
            1
        } else {
            (((body_w as usize) + 1) / 45).max(2)
        };
        cfg_max.min(fit)
    }

    pub(super) fn pane_filter_choices(&self, pane_idx: usize) -> Vec<PaneFilter> {
        let vis = self
            .agent_panes
            .len()
            .min(self.max_agent_panes_allowed().max(1));
        let taken_by_other = |cand: &PaneFilter| {
            self.agent_panes[..vis]
                .iter()
                .enumerate()
                .any(|(i, p)| i != pane_idx && p.filter == *cand)
        };
        let mut out: Vec<PaneFilter> = self
            .state
            .active_members()
            .into_iter()
            .map(|m| PaneFilter::Member(m.name.clone()))
            .filter(|cand| !taken_by_other(cand))
            .collect();
        if !taken_by_other(&PaneFilter::All) {
            out.push(PaneFilter::All);
        }
        out
    }

    pub(super) fn agent_is_visible_in_view(&self, member: &str) -> bool {
        if self.agent_panes.is_empty() {
            return true;
        }
        let vis = self
            .agent_panes
            .len()
            .min(self.max_agent_panes_allowed().max(1));
        self.agent_panes[..vis].iter().any(|p| match &p.filter {
            PaneFilter::All => true,
            PaneFilter::Member(m) => m == member,
        })
    }

    pub(super) fn clear_visible_hidden_unread(&mut self) {
        if self.agent_panes.is_empty() {
            self.hidden_agent_unread.clear();
            return;
        }
        let vis = self
            .agent_panes
            .len()
            .min(self.max_agent_panes_allowed().max(1));
        if self.agent_panes[..vis]
            .iter()
            .any(|p| p.filter == PaneFilter::All)
        {
            self.hidden_agent_unread.clear();
            return;
        }
        let visible: Vec<String> = self.agent_panes[..vis]
            .iter()
            .filter_map(|p| match &p.filter {
                PaneFilter::Member(m) => Some(m.clone()),
                PaneFilter::All => None,
            })
            .collect();
        self.hidden_agent_unread
            .retain(|m| !visible.iter().any(|v| v == m));
    }

    pub(super) fn jump_panes_for_targets(&mut self, targets: &[String]) {
        if self.agent_panes.is_empty() {
            self.main_scroll_up = 0;
            self.main_new_below = false;
            return;
        }
        let vis = self
            .agent_panes
            .len()
            .min(self.max_agent_panes_allowed().max(1));
        let isolated: Vec<String> = self.agent_panes[..vis]
            .iter()
            .filter_map(|p| match &p.filter {
                PaneFilter::Member(m) => Some(m.clone()),
                PaneFilter::All => None,
            })
            .collect();
        for p in &mut self.agent_panes {
            let matches = match &p.filter {
                PaneFilter::All => {
                    // Only jump `Main` when the sent message actually appears in
                    // `Main` (not when every target is isolated in its own pane).
                    targets.is_empty()
                        || !targets.iter().all(|t| isolated.iter().any(|iso| iso == t))
                }
                PaneFilter::Member(m) => targets.is_empty() || targets.iter().any(|t| t == m),
            };
            if matches {
                p.scroll_up = 0;
                p.new_below = false;
            }
        }
    }

    /// Brings what a running agent is writing into view: its side thread, its
    /// own pane, or the live end of its message in the main timeline.
    pub(super) fn jump_to_running(&mut self, member: &str) {
        let Some(r) = self.running.get(member) else {
            return;
        };
        let msg_id = r.msg_id;
        if let Some(root) = r.thread_root {
            self.open_thread_pane(root);
            return;
        }
        self.focus = Focus::Main;
        let vis = self
            .agent_panes
            .len()
            .min(self.max_agent_panes_allowed().max(1));
        let visible = |want: PaneFilter| {
            let mut panes = self.agent_panes[..vis].iter();
            panes.position(|p| p.filter == want)
        };
        let target = if self.agent_panes.is_empty() {
            ScrollTarget::Main
        } else if let Some(idx) = visible(PaneFilter::Member(member.to_string())) {
            self.active_agent_pane = idx;
            self.jump_agent_pane_to_latest(idx);
            return;
        } else if let Some(idx) = visible(PaneFilter::All) {
            self.active_agent_pane = idx;
            ScrollTarget::AgentPane(idx)
        } else {
            // In neither pane: this swaps it into the one you're not using.
            self.open_or_toggle_agent_pane(member);
            self.jump_agent_pane_to_latest(self.active_agent_pane);
            return;
        };
        self.scroll_anchor = Some((target, msg_id, ScrollEdge::End));
    }

    fn is_current_target(&self, member: &str) -> bool {
        let targets = self.main_draft_targets();
        targets.len() == 1 && targets[0] == member
    }

    fn most_recent_other_running(&self, exclude: &str) -> Option<String> {
        self.running
            .iter()
            .filter(|(name, _)| {
                name.as_str() != exclude
                    && self
                        .state
                        .members
                        .get(name.as_str())
                        .is_some_and(|m| m.enabled)
            })
            .max_by_key(|(_, rt)| rt.started)
            .map(|(name, _)| name.clone())
    }

    pub(super) fn open_or_toggle_agent_pane(&mut self, member: &str) {
        if !self.state.members.get(member).is_some_and(|m| m.enabled) {
            self.say(format!("@{member} is not active in this channel"));
            return;
        }
        // Validate terminal width BEFORE closing any open thread so a failed
        // split attempt never disrupts the user's current view.
        if self.agent_panes.is_empty() && self.agent_view_needs_second_agent() {
            return;
        }
        if self.agent_panes.is_empty() && self.max_agent_panes_allowed() < 2 {
            self.say("Terminal too narrow for Agent View split (need ≥ 64 cols)");
            return;
        }

        self.open_thread = None;
        self.focus = Focus::Main;
        self.pane_filter_picker = None;
        self.target_picker = None;
        self.msg_action_menu = None;

        if self.agent_panes.is_empty() {
            if self.is_current_target(member) {
                // Isolating who you're currently talking to: keep them on the
                // left and show the most recently started running peer (or
                // `Others`) on the right.
                let right = self
                    .most_recent_other_running(member)
                    .map(PaneFilter::Member)
                    .unwrap_or(PaneFilter::All);
                let right_lbl = right.label();
                self.agent_panes = vec![
                    AgentPane::new(PaneFilter::Member(member.to_string())),
                    AgentPane::new(right),
                ];
                self.active_agent_pane = 0;
                self.clear_visible_hidden_unread();
                self.save();
                self.say(format!(
                    "Agent View: @{member} | {right_lbl} (click [x] or pill to close)"
                ));
            } else {
                // Isolating another agent: keep `Others` (including your
                // current target) on the left and pop `@member` to the right.
                self.agent_panes = vec![
                    AgentPane::new(PaneFilter::All),
                    AgentPane::new(PaneFilter::Member(member.to_string())),
                ];
                self.active_agent_pane = 1;
                self.clear_visible_hidden_unread();
                self.save();
                self.say(format!(
                    "Agent View: Others | @{member} (click [x] or pill to close)"
                ));
            }
            return;
        }

        let vis_count = self
            .agent_panes
            .len()
            .min(self.max_agent_panes_allowed().max(1));
        if let Some(pos) = self
            .agent_panes
            .iter()
            .position(|p| matches!(&p.filter, PaneFilter::Member(m) if m == member))
        {
            if pos < vis_count {
                // Visible pane: toggle it off cleanly.
                self.close_agent_pane(pos);
            } else {
                // Hidden because the terminal narrowed (e.g. reattached over SSH):
                // swap it into a visible slot instead of deleting it!
                let slot = self.agent_panes[..vis_count]
                    .iter()
                    .position(|p| p.filter == PaneFilter::All)
                    .unwrap_or_else(|| {
                        if vis_count >= 2 {
                            1 - self.active_agent_pane.min(1)
                        } else {
                            0
                        }
                    });
                self.agent_panes.swap(slot, pos);
                self.active_agent_pane = slot;
                self.clear_visible_hidden_unread();
                self.save();
                self.say(format!("Brought @{member} pane into view"));
            }
            return;
        }

        let max_allowed = self.max_agent_panes_allowed().max(2);
        if self.agent_panes.len() < max_allowed {
            self.agent_panes
                .push(AgentPane::new(PaneFilter::Member(member.to_string())));
            self.active_agent_pane = self.agent_panes.len() - 1;
            self.clear_visible_hidden_unread();
            self.save();
            self.say(format!("Added @{member} pane to Agent View"));
        } else {
            // Prefer replacing a visible `Main` pane first so clicking a 2nd agent
            // pill gives `[@agent2 | @agent1]`; otherwise replace the non-active visible pane.
            let slot = self.agent_panes[..vis_count]
                .iter()
                .position(|p| p.filter == PaneFilter::All)
                .unwrap_or_else(|| {
                    if vis_count >= 2 {
                        1 - self.active_agent_pane.min(1)
                    } else {
                        self.active_agent_pane.min(vis_count.saturating_sub(1))
                    }
                });
            self.agent_panes[slot] = AgentPane::new(PaneFilter::Member(member.to_string()));
            self.active_agent_pane = slot;
            self.clear_visible_hidden_unread();
            self.save();
            self.say(format!("Switched pane {} → @{member}", slot + 1));
        }
    }

    pub(super) fn close_agent_pane(&mut self, idx: usize) {
        if idx >= self.agent_panes.len() {
            return;
        }
        self.pane_filter_picker = None;
        // Closing one of two specific agent panes (`@a | @b`) returns to
        // `@remaining | Others` (if remaining is your current target) or
        // `Others | @remaining` rather than dropping the remaining pane.
        if self.agent_panes.len() == 2
            && self
                .agent_panes
                .iter()
                .all(|p| matches!(p.filter, PaneFilter::Member(_)))
        {
            let other = 1 - idx;
            let rem_is_target = match &self.agent_panes[other].filter {
                PaneFilter::Member(m) => self.is_current_target(m),
                PaneFilter::All => false,
            };
            let remaining_lbl = self.agent_panes[other].filter.label();
            self.agent_panes[idx] = AgentPane::new(PaneFilter::All);
            if rem_is_target {
                if other == 1 {
                    self.agent_panes.swap(0, 1);
                }
                self.active_agent_pane = 0;
                self.clear_visible_hidden_unread();
                self.save();
                self.say(format!("Agent View: {remaining_lbl} | Others"));
            } else {
                if idx == 1 {
                    self.agent_panes.swap(0, 1);
                }
                self.active_agent_pane = 1;
                self.clear_visible_hidden_unread();
                self.save();
                self.say(format!("Agent View: Others | {remaining_lbl}"));
            }
            return;
        }
        if self.agent_panes.len() == 2 {
            // Closing this pane exits Agent View; snapshot the 2-pane layout
            // before removing `idx` so `Ctrl-S` restores it cleanly.
            self.snapshot_last_agent_view();
        }
        self.agent_panes.remove(idx);
        if self.agent_panes.len() < 2 {
            self.close_agent_view();
            self.say("Closed Agent View");
        } else {
            if self.active_agent_pane >= self.agent_panes.len() {
                self.active_agent_pane = self.agent_panes.len() - 1;
            }
            self.clear_visible_hidden_unread();
            self.save();
        }
    }

    pub(super) fn close_agent_view(&mut self) {
        let had_panes = !self.agent_panes.is_empty();
        self.snapshot_last_agent_view();
        self.agent_panes.clear();
        self.active_agent_pane = 0;
        self.pane_filter_picker = None;
        self.hidden_agent_unread.clear();
        if had_panes {
            self.save();
        }
    }

    /// Toggles between unified timeline and the remembered Agent View split
    /// (`Ctrl-S` / header `Split` pill), preserving pane assignments, order,
    /// scroll positions, expanded traces, and active pane focus.
    /// With one agent the second pane would always be empty; says how to add one.
    fn agent_view_needs_second_agent(&mut self) -> bool {
        let members = self.state.active_members();
        let [only] = members.as_slice() else {
            return false;
        };
        let kind = match only.kind {
            MemberKind::Claude => "claude",
            MemberKind::Gemini => "gemini",
            MemberKind::Chatgpt => "chatgpt",
        };
        self.say(format!(
            "Agent View needs a second agent: try /add reviewer {kind}"
        ));
        true
    }

    pub(super) fn toggle_agent_view_split(&mut self) {
        if !self.agent_panes.is_empty() {
            self.snapshot_last_agent_view();
            self.agent_panes.clear();
            self.active_agent_pane = 0;
            self.pane_filter_picker = None;
            self.hidden_agent_unread.clear();
            self.focus = Focus::Main;
            self.save();
            self.say("Unified view (Ctrl-S to restore split)");
            return;
        }
        if self.agent_view_needs_second_agent() {
            return;
        }
        if self.max_agent_panes_allowed() < 2 {
            self.say("Terminal too narrow for Agent View split (need ≥ 64 cols)");
            return;
        }
        if let Some(saved) = self.last_agent_view.take() {
            let mut restored: Vec<AgentPane> = Vec::new();
            for sp in saved.panes {
                let valid = match &sp.filter {
                    PaneFilter::All => true,
                    PaneFilter::Member(m) => self.state.members.get(m).is_some_and(|st| st.enabled),
                };
                if valid && !restored.iter().any(|p| p.filter == sp.filter) {
                    restored.push(AgentPane::restore(sp));
                }
            }
            if restored.len() >= 2 {
                let summary = restored
                    .iter()
                    .map(|p| p.filter.label())
                    .collect::<Vec<_>>()
                    .join(" | ");
                self.open_thread = None;
                self.focus = Focus::Main;
                self.pane_filter_picker = None;
                self.target_picker = None;
                self.msg_action_menu = None;
                self.active_agent_pane = saved.active_pane.min(restored.len() - 1);
                self.agent_panes = restored;
                self.clear_visible_hidden_unread();
                self.save();
                self.say(format!("Agent View: {summary} (Ctrl-S for unified)"));
                return;
            }
        }
        // First time pressing Ctrl-S with no remembered layout yet: open a
        // fresh split centered on the current target (or first active agent).
        let target = self
            .main_draft_targets()
            .into_iter()
            .next()
            .or_else(|| self.state.active_members().first().map(|m| m.name.clone()));
        if let Some(member) = target {
            self.open_or_toggle_agent_pane(&member);
        } else {
            self.say("No active agents in channel");
        }
    }

    pub(super) fn set_agent_pane_filter(&mut self, pane_idx: usize, filter: PaneFilter) {
        if pane_idx < self.agent_panes.len() {
            // Prevent duplicate panes: if another pane already shows `filter`,
            // swap the two panes so both keep their scroll positions intact.
            if let Some(other_idx) = self
                .agent_panes
                .iter()
                .enumerate()
                .find(|(i, p)| *i != pane_idx && p.filter == filter)
                .map(|(i, _)| i)
            {
                self.agent_panes.swap(pane_idx, other_idx);
                self.active_agent_pane = pane_idx;
            } else if let Some(p) = self.agent_panes.get_mut(pane_idx) {
                p.filter = filter;
                p.scroll_up = 0;
                p.new_below = false;
                p.last_scroll_ctx = ScrollPinCtx::default();
            }
            self.clear_visible_hidden_unread();
            self.save();
        }
        self.pane_filter_picker = None;
    }

    pub(super) fn run_view_command(&mut self, arg: &str) {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            if !self.agent_panes.is_empty() {
                self.close_agent_view();
                self.say("Closed Agent View");
            } else if let Some(first) = self.state.active_members().first().map(|m| m.name.clone())
            {
                self.open_or_toggle_agent_pane(&first);
            } else {
                self.say("No active agents in channel");
            }
            return;
        }
        let lc = trimmed.to_ascii_lowercase();
        if matches!(lc.as_str(), "off" | "close" | "none" | "single") {
            if self.agent_panes.is_empty() {
                self.say("Agent View is already off");
            } else {
                self.close_agent_view();
                self.say("Closed Agent View");
            }
            return;
        }
        let max_allowed = self.max_agent_panes_allowed();
        if max_allowed < 2 {
            self.say("Terminal too narrow for Agent View split (need ≥ 64 cols)");
            return;
        }
        let mut filters: Vec<PaneFilter> = Vec::new();
        for tok in trimmed.split_whitespace() {
            let name = tok.trim_start_matches('@').to_ascii_lowercase();
            let filter = if matches!(name.as_str(), "all" | "main" | "others") {
                PaneFilter::All
            } else if let Some(m) = self
                .state
                .active_members()
                .into_iter()
                .find(|m| m.name.eq_ignore_ascii_case(&name))
            {
                PaneFilter::Member(m.name.clone())
            } else {
                self.say(format!(
                    "unknown active member `{tok}` (or use `others` / `main` / `off`)"
                ));
                return;
            };
            if !filters.contains(&filter) {
                filters.push(filter);
            }
        }
        if filters.is_empty() {
            self.say("usage: /view [agent1 agent2 | others | off]");
            return;
        }
        let mut focus_idx = 0usize;
        if filters.len() == 1 {
            match filters[0].clone() {
                PaneFilter::Member(m) => {
                    // Match clicking the header pill: current target goes left
                    // (paired with another running agent or Others); any other
                    // agent goes right (with Others on the left).
                    if self.is_current_target(&m) {
                        let right = self
                            .most_recent_other_running(&m)
                            .map(PaneFilter::Member)
                            .unwrap_or(PaneFilter::All);
                        filters.push(right);
                        focus_idx = 0;
                    } else {
                        filters.insert(0, PaneFilter::All);
                        focus_idx = 1;
                    }
                }
                PaneFilter::All => {
                    if let Some(first) = self
                        .state
                        .active_members()
                        .into_iter()
                        .next()
                        .map(|m| PaneFilter::Member(m.name.clone()))
                    {
                        filters.push(first);
                        focus_idx = 0;
                    } else {
                        self.say("Need at least one active agent for Agent View split");
                        return;
                    }
                }
            }
        }
        let truncated = filters.len() > max_allowed;
        filters.truncate(max_allowed);
        let summary = filters
            .iter()
            .map(PaneFilter::label)
            .collect::<Vec<_>>()
            .join(" | ");
        self.open_thread = None;
        self.focus = Focus::Main;
        self.pane_filter_picker = None;
        self.agent_panes = filters.into_iter().map(AgentPane::new).collect();
        self.active_agent_pane = focus_idx.min(self.agent_panes.len().saturating_sub(1));
        self.clear_visible_hidden_unread();
        self.save();
        if truncated {
            self.say(format!(
                "Agent View: {summary} (clamped to max {max_allowed} panes)"
            ));
        } else {
            self.say(format!("Agent View: {summary}"));
        }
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

    pub(super) fn can_batch_printable_keys(&self) -> bool {
        self.leave_prompt.is_none()
            && !self.effort.open
            && !self.usage.open
            && !self.stop_picker
            && !self.switcher.open
            && self.mode_picker.is_none()
            && self.target_picker.is_none()
            && self.pane_filter_picker.is_none()
            && self.msg_action_menu.is_none()
            && self.away_summary.is_none()
            && !self.trust_card_open()
            && self.focus != Focus::Dispatch
            && !self.thread_switcher.open
            && self.perm_queue.is_empty()
            && self.question_queue.is_empty()
            && !self.prefix_armed
            && !self.help
    }

    fn record_channel_save_outcome(&mut self, id: String, ok: bool, err: Option<String>) {
        if ok {
            self.failed_save_channels.remove(&id);
            if self.failed_save_channels.is_empty() {
                self.channel_save_error = None;
            }
        } else if let Some(msg) = err {
            self.failed_save_channels.insert(id);
            self.channel_save_error = Some((format!("Save failed: {msg}"), Instant::now()));
        }
    }

    fn record_workspace_save_outcome(&mut self, ok: bool, err: Option<String>) {
        if ok {
            self.workspace_save_error = None;
        } else if let Some(msg) = err {
            self.workspace_save_error =
                Some((format!("Workspace save failed: {msg}"), Instant::now()));
        }
    }

    #[cfg(test)]
    fn record_channel_save_result(&mut self, res: Result<()>) {
        let id = self.state.id.clone();
        match res {
            Ok(()) => self.record_channel_save_outcome(id, true, None),
            Err(e) => self.record_channel_save_outcome(id, false, Some(format!("{e}"))),
        }
    }

    #[cfg(test)]
    fn record_workspace_save_result(&mut self, res: Result<()>) {
        match res {
            Ok(()) => self.record_workspace_save_outcome(true, None),
            Err(e) => self.record_workspace_save_outcome(false, Some(format!("{e}"))),
        }
    }

    pub(super) fn drain_persist_outcomes(&mut self) -> bool {
        let mut changed = false;
        while let Ok(out) = self.persist_rx.try_recv() {
            changed = true;
            match out {
                PersistOutcome::ChannelSaved { id, ok, err } => {
                    self.record_channel_save_outcome(id, ok, err);
                }
                PersistOutcome::ChannelDeleteFailed { err } => {
                    self.say(format!("Couldn't delete channel files: {err}"));
                }
                PersistOutcome::WorkspaceSaved { ok, err } => {
                    self.record_workspace_save_outcome(ok, err);
                }
            }
        }
        changed
    }

    pub(super) fn flush_persistence(&mut self) {
        if let Some(worker) = &self.persist {
            worker.flush();
        }
        self.drain_persist_outcomes();
    }

    #[cfg(test)]
    pub(super) fn set_store(&mut self, store: ChannelStore) {
        if let Some(mut old) = self.persist.take() {
            old.shutdown();
        }
        let (ptx, prx) = mpsc::channel();
        self.persist = Some(PersistenceWorker::spawn(store.clone(), ptx));
        self.persist_rx = prx;
        self.store = Some(store);
    }

    pub(super) fn delete_channel_files(&mut self, id: &str) {
        self.failed_save_channels.remove(id);
        self.last_stream_save_by_channel.remove(id);
        self.last_trace_save_by_channel.remove(id);
        if self.failed_save_channels.is_empty() {
            self.channel_save_error = None;
        }
        if let Some(worker) = &self.persist {
            worker.enqueue_delete(id.to_string());
        } else if let Some(store) = &self.store {
            let _ = store.delete(id);
        }
    }

    fn sync_agent_pane_state(&mut self) {
        self.state.draft = self.main_input.text.clone();
        self.state.agent_panes = self
            .agent_panes
            .iter()
            .map(|p| p.filter.to_storage_key())
            .collect();
        self.state.last_agent_panes = if self.agent_panes.len() >= 2 {
            self.state.agent_panes.clone()
        } else if let Some(saved) = &self.last_agent_view {
            saved
                .panes
                .iter()
                .map(|p| p.filter.to_storage_key())
                .collect()
        } else {
            Vec::new()
        };
    }

    fn save(&mut self) {
        self.sync_agent_pane_state();
        if let Some(worker) = &self.persist {
            worker.enqueue_save(self.state.clone(), true);
        }
    }

    fn save_checkpoint(&mut self) {
        self.sync_agent_pane_state();
        if let Some(worker) = &self.persist {
            worker.enqueue_save(self.state.clone(), false);
        }
    }

    /// Shuts down and returns the exit code, or the error if the final save
    /// failed (the UI is gone by then, so the footer can't show it).
    fn shutdown_and_report(&mut self) -> Result<i32> {
        self.shutdown();
        let failed = self
            .channel_save_error
            .take()
            .or_else(|| self.workspace_save_error.take());
        match failed {
            Some((msg, _)) => Err(anyhow::anyhow!("{msg}")),
            None => Ok(0),
        }
    }

    fn save_channel_state(&mut self, st: &ChannelState) {
        if let Some(worker) = &self.persist {
            worker.enqueue_save(st.clone(), true);
        }
    }

    fn save_channel_checkpoint(&mut self, st: &ChannelState) {
        if let Some(worker) = &self.persist {
            worker.enqueue_save(st.clone(), false);
        }
    }

    fn save_workspace(&mut self) {
        let ws = WorkspaceManifest {
            version: 1,
            open_channels: self.open_order.clone(),
            active_channel: self.state.id.clone(),
            archived_channels: self.archived_channels.clone(),
            dnd: self.dnd,
            sidebar_override: self.sidebar_override,
        };
        if let Some(worker) = &self.persist {
            worker.enqueue_workspace(ws);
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
        let mut changed = self.drain_persist_outcomes() | self.drain_usage_results();
        let any_running = !self.running.is_empty()
            || self.bg_channels.values().any(|s| !s.running.is_empty())
            || !self.usage.pending.is_empty();
        if any_running {
            self.spinner_tick = self.spinner_tick.wrapping_add(1);
            changed = true;
        }
        if self
            .channel_save_error
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() >= Duration::from_secs(5))
        {
            let retry_ids: Vec<String> = self.failed_save_channels.iter().cloned().collect();
            if retry_ids.is_empty() {
                self.save();
            } else {
                for cid in retry_ids {
                    if cid == self.state.id {
                        self.save();
                    } else if let Some(st) = self.bg_channels.get(&cid).map(|s| s.state.clone()) {
                        self.save_channel_state(&st);
                    } else {
                        self.failed_save_channels.remove(&cid);
                    }
                }
            }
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
                slot.state.agent_panes = slot
                    .agent_panes
                    .iter()
                    .map(|p| p.filter.to_storage_key())
                    .collect();
                slot.state.last_agent_panes = if slot.agent_panes.len() >= 2 {
                    slot.state.agent_panes.clone()
                } else if let Some(saved) = &slot.last_agent_view {
                    saved
                        .panes
                        .iter()
                        .map(|p| p.filter.to_storage_key())
                        .collect()
                } else {
                    Vec::new()
                };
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
        if let Some(worker) = self.persist.as_mut() {
            worker.shutdown();
        }
        self.drain_persist_outcomes();
    }
}

#[cfg(test)]
mod tests;
