//! Shared channel state, `@mention` routing, single-writer safety, context
//! delta building, and on-disk persistence for the channel.

use crate::channel::options;
use crate::config::{ChannelConfig, MemberKind};
use crate::util::{fresh_id, now, state_dir, valid_key};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionPolicy {
    /// Auto-approve file edits; ask interactively in `#tangent` for shell commands.
    #[default]
    AcceptEdits,
    /// Auto-approve safe dev commands (`--permission-mode auto` / `--mode auto`).
    Auto,
    /// Skip all permission prompts (`--dangerously-skip-permissions`).
    Yolo,
}

impl PermissionPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionPolicy::AcceptEdits => "accept-edits",
            PermissionPolicy::Auto => "auto",
            PermissionPolicy::Yolo => "yolo",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            PermissionPolicy::AcceptEdits => 0,
            PermissionPolicy::Auto => 1,
            PermissionPolicy::Yolo => 2,
        }
    }

    pub fn from_u8(v: u8) -> PermissionPolicy {
        match v {
            1 => PermissionPolicy::Auto,
            2 => PermissionPolicy::Yolo,
            _ => PermissionPolicy::AcceptEdits,
        }
    }

    pub fn next(self) -> PermissionPolicy {
        match self {
            PermissionPolicy::AcceptEdits => PermissionPolicy::Auto,
            PermissionPolicy::Auto => PermissionPolicy::Yolo,
            PermissionPolicy::Yolo => PermissionPolicy::AcceptEdits,
        }
    }

    pub fn parse(s: &str) -> Option<PermissionPolicy> {
        match s.trim().to_ascii_lowercase().as_str() {
            "accept-edits" | "accept_edits" | "acceptedits" | "ask" | "default" => {
                Some(PermissionPolicy::AcceptEdits)
            }
            "auto" => Some(PermissionPolicy::Auto),
            "yolo" | "bypass" | "skip" | "allow-all" => Some(PermissionPolicy::Yolo),
            _ => None,
        }
    }
}

/// Thread-safe handle to a channel's current [`PermissionPolicy`] shared with
/// already-running agent turns so mode changes apply immediately mid-turn.
#[derive(Debug, Clone)]
pub struct LivePolicy(std::sync::Arc<std::sync::atomic::AtomicU8>);

impl LivePolicy {
    pub fn new(policy: PermissionPolicy) -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
            policy.as_u8(),
        )))
    }

    pub fn get(&self) -> PermissionPolicy {
        PermissionPolicy::from_u8(self.0.load(std::sync::atomic::Ordering::Acquire))
    }

    pub fn set(&self, policy: PermissionPolicy) {
        self.0
            .store(policy.as_u8(), std::sync::atomic::Ordering::Release);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DefaultTarget {
    Member(String),
    Last,
    All,
}

impl DefaultTarget {
    pub fn parse(s: &str) -> DefaultTarget {
        let trimmed = s.trim().trim_start_matches('@');
        match trimmed.to_ascii_lowercase().as_str() {
            "last" => DefaultTarget::Last,
            "all" | "everyone" | "both" => DefaultTarget::All,
            other => DefaultTarget::Member(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemberState {
    pub name: String,
    pub kind: MemberKind,
    pub command: Vec<String>,
    #[serde(default)]
    pub model: String,
    /// Agent-native options (`/opt`), keyed by CLI flag or ACP config id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
    /// Raw launch arguments from `config.toml`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub session_id: Option<String>,
    /// Highest channel message ID already sent to this member.
    #[serde(default)]
    pub last_seen_id: u64,
    /// Main-channel message IDs `<= last_seen_id` that were still streaming
    /// when this member last ran and should be delivered once they finish.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred_seen_ids: Vec<u64>,
    /// Snapshot of the last team/write status briefed to this member.
    #[serde(default)]
    pub last_briefed: Option<String>,
    /// Latest main-channel context tokens used (`0` when unknown).
    #[serde(default)]
    pub context_used: u64,
    /// Compaction threshold in tokens (`100%` means compaction begins; `0` when unknown).
    #[serde(default)]
    pub context_limit: u64,
}

impl MemberState {
    /// Percentage toward auto-compaction (`0..=100`, where `100%` means
    /// `context_used >= context_limit`), or `None` if unknown.
    pub fn compaction_pct(&self) -> Option<u8> {
        if self.context_limit == 0 {
            return None;
        }
        let pct =
            (self.context_used.saturating_mul(100) + self.context_limit / 2) / self.context_limit;
        Some(pct.min(100) as u8)
    }
}

thread_local! {
    /// Set during `ChannelStore::save` so `<id>.json` omits bulky tool traces
    /// (which are persisted separately in `<id>.traces.json` only when changed)
    /// without cloning `ChannelState`.
    static SKIP_STEPS_SER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn skip_steps_ser(steps: &[TraceStep]) -> bool {
    steps.is_empty() || SKIP_STEPS_SER.with(std::cell::Cell::get)
}

struct SkipStepsGuard;
impl SkipStepsGuard {
    fn enter() -> Self {
        SKIP_STEPS_SER.with(|c| c.set(true));
        SkipStepsGuard
    }
}
impl Drop for SkipStepsGuard {
    fn drop(&mut self) {
        SKIP_STEPS_SER.with(|c| c.set(false));
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    /// Nested tool calls executed inside a subagent (`Agent` / `invoke_subagent`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ToolCall>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Done,
    Skipped,
    Failed,
}

impl PlanStatus {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "done" | "completed" | "complete" => Self::Done,
            "in_progress" | "in-progress" | "active" | "running" => Self::InProgress,
            "failed" | "error" => Self::Failed,
            "skipped" | "cancelled" | "canceled" | "deleted" => Self::Skipped,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub title: String,
    pub status: PlanStatus,
}

/// Chronological intermediate trace item recorded while an agent works
/// (reasoning/thinking text or token count, tool calls, and stage-plan updates).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TraceStep {
    Thinking {
        #[serde(default)]
        text: String,
        #[serde(default)]
        tokens: u64,
    },
    Tool(ToolCall),
    /// Stage checklist update (`agy` `update_steps` / ACP `plan`, or `claude`
    /// `TodoWrite` / `TaskCreate` / `TaskUpdate`). When `replace` is true,
    /// `entries` is the complete ordered checklist; when false, it creates or
    /// updates individual tasks by `id`.
    Plan {
        #[serde(default = "yes")]
        replace: bool,
        #[serde(default)]
        entries: Vec<PlanEntry>,
    },
    /// Interim prose emitted before a subsequent tool call, thinking block, or
    /// plan update — folded into the stage accordion so mid-turn commentary
    /// doesn't push the main timeline down.
    Note {
        #[serde(default)]
        text: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TurnStats {
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub thinking_tokens: u64,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

impl TurnStats {
    pub fn format_compact(&self) -> String {
        let mut parts = Vec::new();
        if self.duration_ms > 0 {
            let secs = self.duration_ms as f64 / 1000.0;
            if secs < 10.0 {
                parts.push(format!("{secs:.1}s"));
            } else {
                parts.push(format!("{}s", secs.round() as u64));
            }
        }
        if self.output_tokens > 0 {
            parts.push(format!("{} out", fmt_tokens(self.output_tokens)));
        }
        if self.cache_read_tokens > 0 {
            parts.push(format!("{} cached", fmt_tokens(self.cache_read_tokens)));
        }
        if self.thinking_tokens > 0 {
            parts.push(format!("{} think", fmt_tokens(self.thinking_tokens)));
        }
        if let Some(c) = self.cost_usd
            && c >= 0.0005
        {
            parts.push(format!("${c:.3}"));
        }
        parts.join(" · ")
    }
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub id: u64,
    #[serde(default)]
    pub thread_root: Option<u64>,
    #[serde(default)]
    pub also_in_main: bool,
    pub author: String,
    #[serde(default)]
    pub role_tag: String,
    pub text: String,
    pub time: u64,
    #[serde(default)]
    pub streaming: bool,
    /// Chronological intermediate steps (thinking + tools) for full trace display.
    #[serde(default, skip_serializing_if = "skip_steps_ser")]
    pub steps: Vec<TraceStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<TurnStats>,
    /// For a thread answer posted to main with `/post`: the thread's root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posted_from: Option<u64>,
    /// Bumped by every [`ChannelState::get_msg_mut`] so the timeline can reuse
    /// a message's rendered lines until it changes. Not saved.
    #[serde(skip)]
    pub rev: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueuedMessage {
    pub text: String,
    #[serde(default)]
    pub thread_root: Option<u64>,
    #[serde(default)]
    pub also_in_main: bool,
    pub targets: Vec<String>,
}

fn workspace_version() -> u32 {
    1
}

/// Crash- and reboot-proof manifest of open & archived channels in a workspace.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceManifest {
    #[serde(default = "workspace_version")]
    pub version: u32,
    #[serde(default)]
    pub open_channels: Vec<String>,
    #[serde(default)]
    pub active_channel: String,
    #[serde(default)]
    pub archived_channels: Vec<String>,
    #[serde(default)]
    pub dnd: bool,
}

impl Default for WorkspaceManifest {
    fn default() -> Self {
        WorkspaceManifest {
            version: 1,
            open_channels: Vec::new(),
            active_channel: String::new(),
            archived_channels: Vec::new(),
            dnd: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelState {
    pub id: String,
    /// Human-friendly channel slug (e.g. `tangent`, `auth`, `sprites`).
    #[serde(default)]
    pub name: String,
    /// Working directory or git worktree for this channel (empty = process cwd).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    /// Git branch name when this channel was created with `--worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    pub created: u64,
    pub updated: u64,
    pub default_target: DefaultTarget,
    /// Single member holding the file-edit write baton. All other members run
    /// in read-only (`plan`) mode to avoid working-tree collisions.
    pub writer: String,
    /// Permission policy for the active writer (`accept-edits`, `auto`, `yolo`).
    /// Read-only seats and side threads always stay in `plan` mode.
    #[serde(default)]
    pub permission_policy: PermissionPolicy,
    #[serde(default)]
    pub last_addressed: Option<String>,
    pub max_auto_hops: u8,
    pub next_msg_id: u64,
    pub members: BTreeMap<String, MemberState>,
    pub messages: Vec<Message>,
    /// Isolated per-thread session IDs keyed by `"{root_id}:{member}"`, so
    /// side-thread discussions never pollute an agent's main session history.
    #[serde(default)]
    pub thread_sessions: BTreeMap<String, String>,
    /// Unsent draft text in `main_input`, persisted across restarts/reboots.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    /// Pre-delivery follow-ups queued while target agent(s) are busy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_inputs: Vec<QueuedMessage>,
    /// Highest message ID the user has viewed in this channel (for unread badge).
    #[serde(default)]
    pub last_read_msg_id: u64,
    /// True if a turn was cut off mid-stream by a crash or reboot.
    #[serde(default)]
    pub interrupted: bool,
    /// Bumped whenever any message's `steps` change so `ChannelStore::save`
    /// only rewrites `<id>.traces.json` when tool traces actually changed.
    #[serde(skip)]
    pub trace_rev: u64,
    /// Bumped whenever messages are added or mutated so UI render caches
    /// (`reply_counts`, `threaded_roots`) skip full scans on unchanged frames.
    #[serde(skip)]
    pub msg_rev: u64,
}

/// Globally diverse pool of mathematicians, scientists, and computer
/// scientists used to auto-name extra agent instances (`/add claude`,
/// `/add gemini`) while keeping the default seats as `@claude` and `@gemini`.
const SCIENTIST_NAMES: &[&str] = &[
    "ramanujan",
    "youyou",
    "ada",
    "aryabhata",
    "chongzhi",
    "noether",
    "bose",
    "wu",
    "khwarizmi",
    "euler",
    "raman",
    "yao",
    "mirzakhani",
    "bhaskara",
    "shenkuo",
    "hypatia",
    "chandra",
    "hua",
    "gauss",
    "kalam",
    "qian",
    "curie",
    "haytham",
    "yukawa",
    "shannon",
    "bhabha",
    "turing",
    "grace",
    "brahmagupta",
    "feynman",
    "knuth",
    "dijkstra",
    "meitner",
    "tesla",
    "kepler",
    "linus",
];

fn provider_label(kind: MemberKind) -> &'static str {
    match kind {
        MemberKind::Claude => "claude",
        MemberKind::Gemini => "gemini",
        MemberKind::Chatgpt => "chatgpt",
    }
}

impl ChannelState {
    pub fn from_config(cfg: &ChannelConfig) -> ChannelState {
        let mut members = BTreeMap::new();
        for (name, mc) in &cfg.members {
            members.insert(
                name.clone(),
                MemberState {
                    name: name.clone(),
                    kind: mc.kind,
                    command: mc.resolved_command(),
                    model: mc.model.clone(),
                    options: mc.options.clone(),
                    extra_args: mc.extra_args.clone(),
                    enabled: true,
                    session_id: None,
                    last_seen_id: 0,
                    deferred_seen_ids: Vec::new(),
                    last_briefed: None,
                    context_used: 0,
                    context_limit: 0,
                },
            );
        }
        let writer = if members.contains_key(&cfg.writer) {
            cfg.writer.clone()
        } else {
            members.keys().next().cloned().unwrap_or_default()
        };
        let cwd = std::env::current_dir()
            .ok()
            .and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ts = now();
        ChannelState {
            id: fresh_id("ch"),
            name: "tangent".into(),
            cwd,
            worktree_branch: None,
            created: ts,
            updated: ts,
            default_target: DefaultTarget::parse(&cfg.default),
            writer,
            permission_policy: PermissionPolicy::AcceptEdits,
            last_addressed: None,
            max_auto_hops: cfg.max_auto_hops,
            next_msg_id: 1,
            members,
            messages: Vec::new(),
            thread_sessions: BTreeMap::new(),
            draft: String::new(),
            queued_inputs: Vec::new(),
            last_read_msg_id: 0,
            interrupted: false,
            trace_rev: 0,
            msg_rev: 0,
        }
    }

    /// Adds any configured default members whose CLI binary is installed on
    /// `PATH` and that have never been added (or removed) in this channel.
    /// Respects explicit `/remove` (which leaves the entry with `enabled: false`).
    pub fn sync_installed_defaults(&mut self, cfg: &ChannelConfig) -> Vec<String> {
        self.sync_installed_defaults_with(cfg, binary_on_path)
    }

    pub fn sync_installed_defaults_with<F: Fn(&str) -> bool>(
        &mut self,
        cfg: &ChannelConfig,
        has_bin: F,
    ) -> Vec<String> {
        let mut added = Vec::new();
        for (name, mc) in &cfg.members {
            if self.members.contains_key(name) {
                continue;
            }
            let command = mc.resolved_command();
            if command.first().is_none_or(|b| !has_bin(b)) {
                continue;
            }
            self.members.insert(
                name.clone(),
                MemberState {
                    name: name.clone(),
                    kind: mc.kind,
                    command,
                    model: mc.model.clone(),
                    options: mc.options.clone(),
                    extra_args: mc.extra_args.clone(),
                    enabled: true,
                    session_id: None,
                    last_seen_id: 0,
                    deferred_seen_ids: Vec::new(),
                    last_briefed: None,
                    context_used: 0,
                    context_limit: 0,
                },
            );
            added.push(name.clone());
        }
        added
    }

    /// Disables default seats whose underlying CLI binary isn't installed on
    /// `PATH`, handing the `writer` baton to a surviving seat when needed.
    /// No-ops if zero installed binaries are detected (avoids disabling every seat).
    pub fn prune_missing_clis(&mut self) -> Vec<String> {
        self.prune_missing_clis_with(binary_on_path)
    }

    pub fn prune_missing_clis_with<F: Fn(&str) -> bool>(&mut self, has_bin: F) -> Vec<String> {
        let active: Vec<(String, bool)> = self
            .members
            .values()
            .filter(|m| m.enabled)
            .map(|m| {
                let ok = m
                    .command
                    .first()
                    .is_some_and(|bin| !bin.is_empty() && has_bin(bin));
                (m.name.clone(), ok)
            })
            .collect();
        if !active.iter().any(|(_, ok)| *ok) {
            return Vec::new();
        }
        let mut disabled = Vec::new();
        for (name, ok) in &active {
            if !ok && let Some(m) = self.members.get_mut(name) {
                m.enabled = false;
                disabled.push(name.clone());
            }
        }
        if disabled.is_empty() {
            return disabled;
        }
        let writer_active = self.members.get(&self.writer).is_some_and(|m| m.enabled);
        if !writer_active && let Some(first) = self.active_members().first().map(|m| m.name.clone())
        {
            self.writer = first;
        }
        disabled
    }

    pub fn display_name(&self) -> &str {
        let n = self.name.trim();
        if n.is_empty() { "tangent" } else { n }
    }

    /// True when the channel was never used (no non-system messages, no draft
    /// or queued follow-ups, and no custom name beyond default `"tangent"`).
    pub fn is_unused(&self) -> bool {
        let trimmed = self.name.trim();
        let default_name = trimmed.is_empty() || trimmed == "tangent";
        default_name
            && !self.messages.iter().any(|m| m.author != "system")
            && self.draft.trim().is_empty()
            && self.queued_inputs.is_empty()
    }

    pub fn effective_cwd(&self) -> String {
        if !self.cwd.is_empty() {
            return self.cwd.clone();
        }
        std::env::current_dir()
            .ok()
            .and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn has_unread(&self) -> bool {
        // Messages are appended in ascending `id` order, so walking from the
        // tail stops immediately when there are no unread messages.
        self.messages
            .iter()
            .rev()
            .take_while(|m| m.id > self.last_read_msg_id)
            .any(|m| m.author != "you" && m.author != "system" && !m.streaming)
    }

    pub fn mark_read(&mut self) {
        if let Some(last) = self.messages.last().map(|m| m.id) {
            self.last_read_msg_id = self.last_read_msg_id.max(last);
        }
    }

    /// Auto-derives a short slug from the first user prompt when the channel
    /// has no custom name yet (e.g. created via bare `/new`).
    pub fn maybe_auto_name(&mut self, text: &str) {
        if !self.name.is_empty() {
            return;
        }
        let words: Vec<String> = text
            .split_whitespace()
            .filter(|w| !w.starts_with('@') && !w.starts_with('/'))
            .map(|w| {
                w.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_lowercase()
            })
            .filter(|w| !w.is_empty())
            .take(3)
            .collect();
        if !words.is_empty() {
            let mut slug = words.join("-");
            if slug.len() > 20 {
                slug.truncate(20);
                slug = slug.trim_end_matches('-').to_string();
            }
            if !slug.is_empty() {
                self.name = slug;
            }
        }
    }

    /// Picks a fresh, non-colliding scientist/mathematician handle for an
    /// auto-named agent instance (`/add claude`, `/add gemini`).
    pub fn pick_auto_member_name(&self) -> String {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in self.id.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= now().wrapping_mul(0x9e3779b97f4a7c15);
        h ^= (self.members.len() as u64).wrapping_mul(0x517cc1b727220a95);
        let start = (h as usize) % SCIENTIST_NAMES.len();
        for offset in 0..SCIENTIST_NAMES.len() {
            let cand = SCIENTIST_NAMES[(start + offset) % SCIENTIST_NAMES.len()];
            if !self.members.contains_key(cand) {
                return cand.to_string();
            }
        }
        let mut idx = 2usize;
        while self.members.contains_key(&format!("agent-{idx}")) {
            idx += 1;
        }
        format!("agent-{idx}")
    }

    /// Adds (or reconfigures) a dynamic member seat so users can run multiple
    /// instances of the same CLI (e.g. `/add claude`, `/add gemini --model M`,
    /// or `/add reviewer claude --model sonnet`). When `name` is empty, picks
    /// a unique global scientist/mathematician handle automatically.
    pub fn add_member(&mut self, name: &str, kind: MemberKind, model: String) -> Result<String> {
        let cleaned = name.trim().trim_start_matches('@').to_ascii_lowercase();
        let name = if cleaned.is_empty() {
            let default_handle = provider_label(kind);
            if !self.members.get(default_handle).is_some_and(|m| m.enabled) {
                default_handle.to_string()
            } else {
                self.pick_auto_member_name()
            }
        } else {
            cleaned
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            bail!("invalid member name `{name}`");
        }
        if matches!(
            name.as_str(),
            "all" | "everyone" | "both" | "you" | "system"
        ) {
            bail!("`{name}` is a reserved name");
        }
        let command = match kind {
            MemberKind::Claude => vec!["claude".into()],
            MemberKind::Gemini => vec!["agy".into()],
            MemberKind::Chatgpt => vec!["codex".into()],
        };
        let entry = self
            .members
            .entry(name.clone())
            .or_insert_with(|| MemberState {
                name: name.clone(),
                kind,
                command: command.clone(),
                model: model.clone(),
                options: BTreeMap::new(),
                extra_args: Vec::new(),
                enabled: true,
                session_id: None,
                last_seen_id: 0,
                deferred_seen_ids: Vec::new(),
                last_briefed: None,
                context_used: 0,
                context_limit: 0,
            });
        if entry.kind != kind || entry.model != model {
            entry.session_id = None;
            entry.last_briefed = None;
            entry.context_used = 0;
            entry.context_limit = 0;
        }
        if entry.kind != kind {
            // Option names are per-CLI.
            entry.options.clear();
            entry.extra_args.clear();
        }
        entry.kind = kind;
        entry.command = command;
        entry.model = model.clone();
        entry.enabled = true;
        let provider = provider_label(kind);
        let m_info = if model.is_empty() {
            String::new()
        } else {
            format!(" --model {model}")
        };
        Ok(format!(
            "Added @{name} ({provider}{m_info}, read-only). Tag @{name} or `/writer {name}` to grant edits."
        ))
    }

    /// Removes (disables) an active member seat from the channel, handing the
    /// write baton to a remaining member if needed.
    pub fn remove_member(&mut self, target: &str) -> Result<String> {
        let target = target.trim().trim_start_matches('@');
        if target.is_empty() {
            bail!("usage: /remove <member>");
        }
        let resolved = if self.members.get(target).is_some_and(|m| m.enabled) {
            target.to_string()
        } else {
            bail!("no active member `{target}`");
        };
        if self.active_members().len() <= 1 {
            bail!("can't remove @{resolved}: at least one active agent is required");
        }
        if let Some(m) = self.members.get_mut(&resolved) {
            m.enabled = false;
        }
        if self.last_addressed.as_deref() == Some(resolved.as_str()) {
            self.last_addressed = None;
        }
        let mut baton_note = String::new();
        if self.writer == resolved
            && let Some(next_writer) = self.active_members().first().map(|m| m.name.clone())
        {
            self.writer = next_writer.clone();
            baton_note = format!(" (write baton → @{next_writer})");
        }
        Ok(format!("Removed @{resolved}{baton_note}"))
    }

    pub fn thread_session_key(root_id: u64, member: &str) -> String {
        format!("{root_id}:{member}")
    }

    pub fn thread_session(&self, root_id: u64, member: &str) -> Option<&str> {
        self.thread_sessions
            .get(&Self::thread_session_key(root_id, member))
            .map(String::as_str)
    }

    pub fn set_thread_session(&mut self, root_id: u64, member: &str, session_id: String) {
        self.thread_sessions
            .insert(Self::thread_session_key(root_id, member), session_id);
    }

    /// Every message that has at least one thread reply, most recently active first.
    pub fn threaded_roots(&self) -> Vec<(u64, usize, u64, String)> {
        let mut stats: std::collections::HashMap<u64, (usize, u64)> =
            std::collections::HashMap::new();
        for m in &self.messages {
            if let Some(root) = m.thread_root {
                let entry = stats.entry(root).or_insert((0, 0));
                entry.0 += 1;
                entry.1 = entry.1.max(m.time);
            }
        }
        if stats.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(stats.len());
        for m in &self.messages {
            if m.thread_root.is_some() {
                continue;
            }
            if let Some(&(count, max_reply_time)) = stats.get(&m.id) {
                let last = max_reply_time.max(m.time);
                out.push((m.id, count, last, crate::util::quote(&m.text, 56)));
            }
        }
        out.sort_by_key(|(_, _, last, _)| std::cmp::Reverse(*last));
        out
    }

    /// Autocomplete entries shown when the user types `@` in the input box:
    /// `(insert_token, description)`.
    pub fn mention_candidates(&self, prefix: &str) -> Vec<(String, String)> {
        let p = prefix.to_ascii_lowercase();
        let mut items: Vec<(String, String)> = Vec::new();
        for m in self.active_members() {
            let provider = provider_label(m.kind);
            let write = if self.can_write(&m.name) {
                " ✎ writer"
            } else {
                " · read-only"
            };
            let model = if m.model.is_empty() {
                String::new()
            } else {
                format!(" ({})", m.model)
            };
            items.push((format!("@{}", m.name), format!("{provider}{write}{model}")));
        }
        items.push(("@all".into(), "broadcast to every active agent".into()));
        items
            .into_iter()
            .filter(|(tok, _)| {
                let name = tok.trim_start_matches('@');
                p.is_empty() || name.starts_with(&p)
            })
            .collect()
    }

    pub fn active_members(&self) -> Vec<&MemberState> {
        let mut list: Vec<&MemberState> = self.members.values().filter(|m| m.enabled).collect();
        list.sort_by_key(|m| (if self.writer == m.name { 0 } else { 1 }, m.name.as_str()));
        list
    }

    pub fn can_write(&self, member: &str) -> bool {
        self.writer == member
    }

    pub fn push_message(
        &mut self,
        author: impl Into<String>,
        role_tag: impl Into<String>,
        text: impl Into<String>,
        thread_root: Option<u64>,
        also_in_main: bool,
        streaming: bool,
    ) -> u64 {
        let id = self.next_msg_id;
        self.next_msg_id += 1;
        let ts = now();
        self.updated = ts;
        self.messages.push(Message {
            id,
            thread_root,
            also_in_main,
            author: author.into(),
            role_tag: role_tag.into(),
            text: text.into(),
            time: ts,
            streaming,
            steps: Vec::new(),
            stats: None,
            posted_from: None,
            rev: 0,
        });
        self.msg_rev = self.msg_rev.wrapping_add(1);
        id
    }

    /// How `m` is introduced in an agent's prompt: `author (role)`, plus the
    /// side thread it came from when it was sent or posted to main from one.
    pub fn speaker_tag(&self, m: &Message) -> String {
        let mut tag = author_tag(m);
        if let Some(root) = m
            .thread_root
            .or(m.posted_from)
            .and_then(|r| self.get_msg(r))
        {
            tag.push_str(&format!(
                " · from side thread #{} on {}: \"{}\"",
                root.id,
                root.author,
                crate::util::quote(&root.text, 80)
            ));
        }
        tag
    }

    /// The root of the side thread containing message `id`, which may be the
    /// root itself or any reply. Errors if `id` has no thread.
    pub fn thread_root_of(&self, id: u64) -> Result<u64> {
        let msg = self
            .get_msg(id)
            .ok_or_else(|| anyhow!("no message #{id} in channel {}", self.id))?;
        let root_id = msg.thread_root.unwrap_or(id);
        if self.reply_count(root_id) == 0 {
            bail!("message #{id} has no side thread");
        }
        Ok(root_id)
    }

    /// The side thread containing message `id` (its root or any reply), as
    /// plain text for `tangent read-thread` and `/thread`.
    pub fn thread_transcript(&self, id: u64) -> Result<String> {
        let root_id = self.thread_root_of(id)?;
        let root = self
            .get_msg(root_id)
            .ok_or_else(|| anyhow!("thread root #{root_id} is missing from channel {}", self.id))?;
        let replies = self.thread_replies(root_id);
        let mut out = format!(
            "Side thread #{root_id} in channel {}, started on this main message:\n\n[{}]: {}\n",
            self.id,
            author_tag(root),
            root.text.trim()
        );
        for m in replies {
            let sent = if m.also_in_main {
                " · also sent to main"
            } else {
                ""
            };
            out.push_str(&format!("\n[{}{sent}]: {}\n", author_tag(m), m.text.trim()));
        }
        Ok(out)
    }

    pub fn set_permissions(&mut self, arg: &str) -> Result<String> {
        let policy = PermissionPolicy::parse(arg).ok_or_else(|| {
            anyhow!("unknown permission mode `{arg}` (use accept-edits, auto, or yolo)")
        })?;
        self.permission_policy = policy;
        let desc = match policy {
            PermissionPolicy::AcceptEdits => "edits auto-approved, commands prompt in #tangent",
            PermissionPolicy::Auto => "safe commands auto-approved by CLI auto mode",
            PermissionPolicy::Yolo => {
                "all writer tool permissions auto-approved; read-only seats still prompt"
            }
        };
        Ok(format!("Writer permissions: {} ({desc})", policy.as_str()))
    }

    pub fn set_model(&mut self, target: &str, model: &str) -> Result<String> {
        let target = target.trim().trim_start_matches('@');
        if !self.members.contains_key(target) {
            bail!("unknown member `{target}`");
        }
        let resolved = target.to_string();
        let model = model.trim();
        let m = self.members.get_mut(&resolved).unwrap();
        m.model = if model.eq_ignore_ascii_case("default") || model == "-" {
            String::new()
        } else {
            model.to_string()
        };
        if m.model.is_empty() {
            Ok(format!("@{resolved} model reset to CLI default"))
        } else {
            Ok(format!("@{resolved} model set to `{}`", m.model))
        }
    }

    /// Sets (or with `default` clears) one agent-native option for `/opt`.
    /// Values are checked against whatever the CLI has advertised so far.
    pub fn set_option(&mut self, target: &str, key: &str, value: &str) -> Result<String> {
        let name = target.trim().trim_start_matches('@').to_string();
        let Some(m) = self.members.get(&name) else {
            bail!("unknown member `{name}`");
        };
        let kind = m.kind;
        let mut key = options::normalize_key(key);
        let value = value.trim();
        if key.is_empty() || value.is_empty() {
            bail!("usage: /opt {name} <key> <value|default>");
        }
        if key.eq_ignore_ascii_case("model") {
            return self.set_model(&name, value);
        }
        if let Some(why) = options::reserved(kind, &key) {
            bail!("`{key}` is {why}");
        }
        // Gemini (`agy`) calls effort `thought_level` over ACP and `--effort` on the CLI.
        let alias = match (kind, key.as_str()) {
            (MemberKind::Gemini, "effort") => {
                key = options::effort_key(kind).to_string();
                Some("effort")
            }
            (MemberKind::Gemini, "thought_level") => Some("effort"),
            _ => None,
        };
        let m = self.members.get_mut(&name).unwrap();
        if matches!(
            value.to_ascii_lowercase().as_str(),
            "default" | "-" | "unset" | "reset"
        ) {
            let removed = m.options.remove(&key).is_some()
                | alias.is_some_and(|a| m.options.remove(a).is_some());
            return Ok(if removed {
                format!("@{name} `{key}` reset to the CLI default")
            } else {
                format!("@{name} has no `{key}` set")
            });
        }
        let acp = kind == MemberKind::Gemini;
        let mut specs =
            options::cached_flags(&options::help_argv(kind, &m.command, acp)).unwrap_or_default();
        if acp {
            specs.extend(options::cached_session(&m.command).unwrap_or_default());
        }
        if kind == MemberKind::Chatgpt
            && key == "effort"
            && let Some(info) = options::effort_info(kind, &m.command, &m.model)
            && !info.levels.is_empty()
            && !info.levels.iter().any(|l| l == value)
        {
            bail!(
                "`{value}` isn't a valid effort: {}",
                info.levels.join(" | ")
            );
        }
        options::validate(&specs, &key, value)?;
        let note = if specs.is_empty() || options::is_advertised(&specs, &key) {
            String::new()
        } else {
            format!(" — not in @{name}'s advertised options (see /opt {name})")
        };
        if let Some(a) = alias {
            m.options.remove(a);
        }
        m.options.insert(key.clone(), value.to_string());
        Ok(format!("@{name} `{key}={value}` from the next turn{note}"))
    }

    /// `/effort <member> <level|default>`: `effort` on Claude, `thought_level` on agy.
    pub fn set_effort(&mut self, target: &str, level: &str) -> Result<String> {
        let name = target.trim().trim_start_matches('@');
        let Some(m) = self.members.get(name) else {
            bail!("unknown member `{name}`");
        };
        let key = options::effort_key(m.kind);
        self.set_option(name, key, level)
    }

    fn msg_index(&self, id: u64) -> Option<usize> {
        self.messages
            .binary_search_by_key(&id, |m| m.id)
            .ok()
            .or_else(|| self.messages.iter().position(|m| m.id == id))
    }

    pub fn get_msg(&self, id: u64) -> Option<&Message> {
        self.msg_index(id).map(|i| &self.messages[i])
    }

    /// The only way to change a stored message; marks it changed for the
    /// timeline's render cache.
    pub fn get_msg_mut(&mut self, id: u64) -> Option<&mut Message> {
        let i = self.msg_index(id)?;
        let m = &mut self.messages[i];
        m.rev = m.rev.wrapping_add(1);
        self.msg_rev = self.msg_rev.wrapping_add(1);
        Some(m)
    }

    pub fn bump_trace_rev(&mut self) {
        self.trace_rev = self.trace_rev.wrapping_add(1);
    }

    pub fn main_messages(&self) -> Vec<&Message> {
        self.messages
            .iter()
            .filter(|m| m.thread_root.is_none() || m.also_in_main)
            .collect()
    }

    pub fn thread_replies(&self, root_id: u64) -> Vec<&Message> {
        self.messages
            .iter()
            .filter(|m| m.thread_root == Some(root_id))
            .collect()
    }

    /// Reply counts for every thread root, in one pass.
    pub fn reply_counts(&self) -> std::collections::HashMap<u64, usize> {
        let mut counts = std::collections::HashMap::new();
        for root in self.messages.iter().filter_map(|m| m.thread_root) {
            *counts.entry(root).or_insert(0) += 1;
        }
        counts
    }

    pub fn reply_count(&self, root_id: u64) -> usize {
        self.messages
            .iter()
            .filter(|m| m.thread_root == Some(root_id))
            .count()
    }

    /// Moves the single-writer edit baton to an active member.
    pub fn set_writer(&mut self, target: &str) -> Result<String> {
        let target = target.trim().trim_start_matches('@');
        let resolved = if self.members.get(target).is_some_and(|m| m.enabled) {
            target.to_string()
        } else {
            bail!("no active member `{target}`");
        };
        self.writer = resolved.clone();
        Ok(format!(
            "Write baton handed to {resolved} (all others are read-only)"
        ))
    }

    pub fn set_default(&mut self, spec: &str) -> Result<String> {
        let target = DefaultTarget::parse(spec);
        if let DefaultTarget::Member(ref name) = target
            && !self.members.get(name).is_some_and(|m| m.enabled)
        {
            bail!("no active member `{name}`");
        }
        self.default_target = target;
        Ok(format!(
            "Unmentioned messages now go to: {}",
            self.default_label()
        ))
    }

    /// Scans `text` for `@mentions` of active members or `@all`.
    /// Ignores email addresses (requires start-of-string or non-alphanumeric before `@`).
    pub fn resolve_mentions(&self, text: &str, exclude: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'@' {
                let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
                if boundary {
                    let start = i + 1;
                    let mut end = start;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric()
                            || bytes[end] == b'-'
                            || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    if end > start {
                        let token = text[start..end].to_ascii_lowercase();
                        match token.as_str() {
                            "all" | "everyone" | "both" => {
                                for m in self.active_members() {
                                    if exclude != Some(m.name.as_str()) && !out.contains(&m.name) {
                                        out.push(m.name.clone());
                                    }
                                }
                            }
                            other => {
                                let resolved = self
                                    .members
                                    .get(other)
                                    .filter(|m| m.enabled)
                                    .map(|m| m.name.clone());
                                if let Some(name) = resolved
                                    && exclude != Some(name.as_str())
                                    && !out.contains(&name)
                                {
                                    out.push(name);
                                }
                            }
                        }
                    }
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
        out
    }

    /// `@mentions` in an agent's reply that hand the turn off: only those in
    /// plain prose count, not ones inside fenced code blocks, `>` quotes or
    /// inline code spans (an agent quoting a message or showing syntax is
    /// not asking that member to act).
    pub fn handoff_mentions(&self, text: &str, exclude: Option<&str>) -> Vec<String> {
        let mut plain = String::new();
        let mut fence: Option<&str> = None;
        for line in text.lines() {
            let t = line.trim_start();
            let marker = ["```", "~~~"].into_iter().find(|m| t.starts_with(m));
            match (fence, marker) {
                (None, Some(m)) => {
                    fence = Some(m);
                    continue;
                }
                (Some(open), Some(m)) if open == m => {
                    fence = None;
                    continue;
                }
                (Some(_), _) => continue,
                (None, None) => {}
            }
            if t.starts_with('>') {
                continue;
            }
            plain.push_str(&strip_inline_code(line));
            plain.push('\n');
        }
        self.resolve_mentions(&plain, exclude)
    }

    /// Determines which agent(s) should answer a user message: explicit
    /// `@mentions` win; otherwise falls back to `self.default_target`.
    pub fn resolve_user_targets(&self, text: &str) -> Vec<String> {
        let explicit = self.resolve_mentions(text, None);
        if !explicit.is_empty() {
            return explicit;
        }
        match &self.default_target {
            DefaultTarget::All => self
                .active_members()
                .into_iter()
                .map(|m| m.name.clone())
                .collect(),
            DefaultTarget::Last => {
                if let Some(last) = &self.last_addressed
                    && self.members.get(last).is_some_and(|m| m.enabled)
                {
                    return vec![last.clone()];
                }
                self.fallback_member().into_iter().collect()
            }
            DefaultTarget::Member(name) => {
                if self.members.get(name).is_some_and(|m| m.enabled) {
                    vec![name.clone()]
                } else {
                    self.fallback_member().into_iter().collect()
                }
            }
        }
    }

    fn fallback_member(&self) -> Option<String> {
        if self.members.get(&self.writer).is_some_and(|m| m.enabled) {
            return Some(self.writer.clone());
        }
        self.active_members()
            .into_iter()
            .next()
            .map(|m| m.name.clone())
    }

    pub fn default_label(&self) -> String {
        match &self.default_target {
            DefaultTarget::All => "all".into(),
            DefaultTarget::Last => match &self.last_addressed {
                Some(m) => format!("{m} (last)"),
                None => self
                    .fallback_member()
                    .map(|m| format!("{m} (last)"))
                    .unwrap_or_else(|| "last".into()),
            },
            DefaultTarget::Member(name) => name.clone(),
        }
    }

    /// Concise prompt label without the `(last)` suffix (shown in the footer).
    pub fn default_prompt_label(&self) -> String {
        match &self.default_target {
            DefaultTarget::All => "all".into(),
            DefaultTarget::Last => self
                .last_addressed
                .clone()
                .or_else(|| self.fallback_member())
                .unwrap_or_else(|| "last".into()),
            DefaultTarget::Member(name) => name.clone(),
        }
    }

    /// Footer-formatted default target with `@` prefix, plus the concrete
    /// member name (when one is targeted) for colouring.
    pub fn default_mention_target(&self) -> (String, Option<String>) {
        match &self.default_target {
            DefaultTarget::All => ("@all".into(), None),
            DefaultTarget::Last => match self
                .last_addressed
                .clone()
                .or_else(|| self.fallback_member())
            {
                Some(m) => (format!("@{m} (last)"), Some(m)),
                None => ("last".into(), None),
            },
            DefaultTarget::Member(name) => (format!("@{name}"), Some(name.clone())),
        }
    }

    /// If the triggering message (`up_to_msg_id`) in a main-channel turn is a
    /// user native CLI slash command (sent via `//cmd` or `@agent //cmd`),
    /// returns `(msg_id, "/cmd ...")`. Kept in one helper so `build_turn_prompt`
    /// and `mark_briefed` agree on deferring backlog and channel updates.
    fn main_native_slash(&self, member_name: &str, up_to_msg_id: u64) -> Option<(u64, &str)> {
        let member = self.members.get(member_name)?;
        let msg = self.get_msg(up_to_msg_id)?;
        if msg.id <= member.last_seen_id
            || msg.author != "you"
            || msg.streaming
            || !(msg.thread_root.is_none() || msg.also_in_main)
        {
            return None;
        }
        let cmd = extract_native_slash(msg.text.trim())?;
        Some((msg.id, cmd))
    }

    /// True when `up_to_msg_id` is a main-channel native CLI slash command
    /// (`//cmd` / `@agent //cmd`), which must run standalone and never be
    /// coalesced with adjacent turns.
    pub fn is_native_slash_msg(&self, member_name: &str, up_to_msg_id: u64) -> bool {
        self.main_native_slash(member_name, up_to_msg_id).is_some()
    }

    /// Builds the prompt sent to `member` for a turn: includes role framing on
    /// first turn (or whenever role/write-baton changed) plus all unseen
    /// channel messages (and thread context when replying in a thread).
    pub fn build_turn_prompt(
        &self,
        member_name: &str,
        thread_root: Option<u64>,
        up_to_msg_id: u64,
    ) -> String {
        self.build_turn_prompt_inner(member_name, thread_root, up_to_msg_id, false)
    }

    /// Builds a full fresh-session prompt (briefing + entire history up to
    /// `up_to_msg_id`), used when resuming a backend session fails and falls
    /// back to starting a brand-new session.
    pub fn build_turn_prompt_fresh(
        &self,
        member_name: &str,
        thread_root: Option<u64>,
        up_to_msg_id: u64,
    ) -> String {
        self.build_turn_prompt_inner(member_name, thread_root, up_to_msg_id, true)
    }

    fn build_turn_prompt_inner(
        &self,
        member_name: &str,
        thread_root: Option<u64>,
        up_to_msg_id: u64,
        force_fresh: bool,
    ) -> String {
        let Some(member) = self.members.get(member_name) else {
            return String::new();
        };
        let is_thread = thread_root.is_some();
        if !is_thread
            && let Some((_, native_cmd)) = self.main_native_slash(member_name, up_to_msg_id)
        {
            return native_cmd.to_string();
        }
        let provider = provider_label(member.kind);
        let has_existing_session = !force_fresh
            && match thread_root {
                Some(root) => self.thread_session(root, member_name).is_some(),
                None => member.session_id.is_some(),
            };
        let can_write = !is_thread && self.can_write(member_name);
        let roster: Vec<String> = self
            .active_members()
            .into_iter()
            .map(|m| {
                let p = provider_label(m.kind);
                let w = if self.can_write(&m.name) {
                    "writer"
                } else {
                    "read-only"
                };
                if m.name == p {
                    format!("@{} ({w})", m.name)
                } else {
                    format!("@{} ({p}, {w})", m.name)
                }
            })
            .collect();
        let brief_key = format!("{provider}:{can_write}:{}", roster.join(","));

        let mut sections = Vec::new();
        if is_thread && !has_existing_session {
            sections.push(format!(
                "[tangent side-thread briefing]\n\
                 You are @{member_name} ({provider}) in an isolated side thread off the main #tangent channel.\n\
                 Side threads are READ-ONLY (do not edit files). Main channel sessions do not see thread chatter unless posted back. Be concise and focused on the thread topic."
            ));
        } else if !is_thread
            && (force_fresh || member.session_id.is_none() || member.last_briefed.is_none())
        {
            let write_rule = if can_write {
                "You currently hold the write baton and may edit files in the working tree."
            } else {
                "You are currently in READ-ONLY mode (another agent holds the write baton). Do not edit files; focus on review, architecture, analysis, and concrete suggestions."
            };
            sections.push(format!(
                "[tangent channel briefing]\n\
                 You are @{member_name} ({provider}) in a shared Slack-style engineering channel with the user and: {}.\n\
                 {write_rule}\n\
                 Rules:\n\
                 - Be concise and direct; don't repeat what other participants already said.\n\
                 - For multi-step work, track progress with your plan/checklist tool (`TaskCreate`/`TaskUpdate` for Claude, `update_steps` for Gemini) rather than posting repeated prose status updates between tool calls.\n\
                 - Only include `@<handle>` in your reply when you specifically want that other agent to take the next turn (handoff or review request); otherwise omit `@mentions` so the user stays in control.\n\
                 - A message tagged `from side thread #N` was sent from a side thread you can't see. If it refers to something you don't have (\"this fix\", \"the plan\"), run `{} N` to read that thread before acting.",
                roster.join(", "),
                read_thread_cmd()
            ));
        } else if !is_thread && member.last_briefed.as_deref() != Some(brief_key.as_str()) {
            let mode = if can_write {
                "writer (may edit files)"
            } else {
                "read-only (do not edit files)"
            };
            sections.push(format!(
                "[Channel update: you are now @{member_name} ({provider}, {mode}). Team: {}]",
                roster.join(", ")
            ));
        }

        // For a fresh non-forked thread (e.g. `agy`, which has no CLI fork
        // flag, or Claude when main hasn't run yet), seed recent main context.
        let will_fork = member.kind == MemberKind::Claude && member.session_id.is_some();
        if is_thread && !has_existing_session && !will_fork {
            let recent: Vec<&Message> = self
                .messages
                .iter()
                .filter(|m| {
                    m.id <= up_to_msg_id
                        && (m.thread_root.is_none() || m.also_in_main)
                        && m.author != "system"
                        && !m.streaming
                })
                .rev()
                .take(8)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if !recent.is_empty() {
                let mut lines = vec!["[Recent main channel context]".to_string()];
                for m in recent {
                    lines.push(format!("[{}]: {}", self.speaker_tag(m), m.text.trim()));
                }
                sections.push(lines.join("\n"));
            }
        } else if !is_thread {
            // Unseen main-channel messages since this member's last turn.
            // Exclude this member's own prior main replies when resuming an
            // existing session (they already have them in session context) so
            // we never need to advance `last_seen_id` past reply IDs and skip
            // queued msgs. Their thread answers (sent back or `/post`ed) came
            // from a separate thread session, so the main session needs them.
            let last_seen = if force_fresh { 0 } else { member.last_seen_id };
            let unseen: Vec<&Message> = self
                .messages
                .iter()
                .filter(|m| {
                    let own_main_reply = m.author == member_name
                        && m.thread_root.is_none()
                        && m.posted_from.is_none();
                    let in_window = (m.id > last_seen && m.id <= up_to_msg_id)
                        || (!force_fresh && member.deferred_seen_ids.contains(&m.id));
                    in_window
                        && (m.thread_root.is_none() || m.also_in_main)
                        && m.author != "system"
                        && !m.streaming
                        && !(has_existing_session && own_main_reply)
                })
                .collect();
            if !unseen.is_empty() {
                let mut lines = Vec::new();
                for m in unseen {
                    lines.push(format!("[{}]: {}", self.speaker_tag(m), m.text.trim()));
                }
                sections.push(lines.join("\n\n"));
            }
        }

        if let Some(root_id) = thread_root {
            let mut tlines = Vec::new();
            if !has_existing_session && let Some(root) = self.get_msg(root_id) {
                tlines.push(format!(
                    "[Thread on {}: \"{}\"]",
                    root.author,
                    crate::util::quote(&root.text, 200)
                ));
            }
            // On first turn in this thread include all thread replies so far;
            // on resumed thread turns send just the latest reply(ies).
            let replies: Vec<&Message> = self
                .messages
                .iter()
                .filter(|m| m.thread_root == Some(root_id) && m.id <= up_to_msg_id && !m.streaming)
                .collect();
            let slice = if has_existing_session {
                // Only messages after this member's last reply in the thread.
                let after = replies
                    .iter()
                    .rposition(|m| m.author == member_name)
                    .map(|i| i + 1)
                    .unwrap_or(0);
                &replies[after..]
            } else {
                &replies[..]
            };
            if let Some(last) = slice.last()
                && last.id == up_to_msg_id
                && last.author == "you"
                && let Some(native_cmd) = extract_native_slash(last.text.trim())
            {
                return native_cmd.to_string();
            }
            for m in slice {
                let tag = if m.role_tag.is_empty() {
                    m.author.clone()
                } else {
                    format!("{} ({})", m.author, m.role_tag)
                };
                tlines.push(format!("[{tag}]: {}", m.text.trim()));
            }
            if !tlines.is_empty() {
                sections.push(tlines.join("\n\n"));
            }
        }
        sections.join("\n\n")
    }

    pub fn mark_briefed(&mut self, member_name: &str, up_to_msg_id: u64) {
        if let Some((slash_id, _)) = self.main_native_slash(member_name, up_to_msg_id) {
            let Some((prev_seen, prev_deferred, has_existing_session)) =
                self.members.get(member_name).map(|m| {
                    (
                        m.last_seen_id,
                        m.deferred_seen_ids.clone(),
                        m.session_id.is_some(),
                    )
                })
            else {
                return;
            };
            // None of the previously deferred messages or intervening backlog
            // were sent during the slash-command turn: preserve all of them for
            // the next normal turn and leave `last_briefed` untouched.
            let mut next_deferred: Vec<u64> = prev_deferred
                .into_iter()
                .filter(|&id| id != slash_id && self.get_msg(id).is_some())
                .collect();
            for msg in &self.messages {
                let own_main_reply = msg.author == member_name
                    && msg.thread_root.is_none()
                    && msg.posted_from.is_none();
                if msg.id > prev_seen
                    && msg.id < up_to_msg_id
                    && msg.id != slash_id
                    && (msg.thread_root.is_none() || msg.also_in_main)
                    && msg.author != "system"
                    && !(has_existing_session && own_main_reply)
                    && !next_deferred.contains(&msg.id)
                {
                    next_deferred.push(msg.id);
                }
            }
            if let Some(m) = self.members.get_mut(member_name) {
                m.last_seen_id = m.last_seen_id.max(up_to_msg_id);
                m.deferred_seen_ids = next_deferred;
            }
            return;
        }

        let roster: Vec<String> = self
            .active_members()
            .into_iter()
            .map(|m| {
                let p = provider_label(m.kind);
                let w = if self.can_write(&m.name) {
                    "writer"
                } else {
                    "read-only"
                };
                if m.name == p {
                    format!("@{} ({w})", m.name)
                } else {
                    format!("@{} ({p}, {w})", m.name)
                }
            })
            .collect();
        let can_write = self.can_write(member_name);
        let Some((prev_seen, prev_deferred)) = self
            .members
            .get(member_name)
            .map(|m| (m.last_seen_id, m.deferred_seen_ids.clone()))
        else {
            return;
        };
        let mut next_deferred: Vec<u64> = prev_deferred
            .into_iter()
            .filter(|&id| self.get_msg(id).is_some_and(|msg| msg.streaming))
            .collect();
        for msg in &self.messages {
            if msg.id > prev_seen
                && msg.id <= up_to_msg_id
                && msg.streaming
                && (msg.thread_root.is_none() || msg.also_in_main)
                && msg.author != "system"
                && msg.author != member_name
                && !next_deferred.contains(&msg.id)
            {
                next_deferred.push(msg.id);
            }
        }
        if let Some(m) = self.members.get_mut(member_name) {
            let provider = provider_label(m.kind);
            m.last_briefed = Some(format!("{provider}:{can_write}:{}", roster.join(",")));
            m.last_seen_id = m.last_seen_id.max(up_to_msg_id);
            m.deferred_seen_ids = next_deferred;
        }
    }
}

/// Extracts a native CLI slash command (`/cmd ...`) from a user message after
/// skipping any leading `@handle` routing prefixes (e.g. `@claude /compact` ->
/// `Some("/compact")`). Returns `None` for normal prose or bare `/`.
pub fn extract_native_slash(text: &str) -> Option<&str> {
    let mut rest = text.trim();
    while rest.starts_with('@') {
        let after_at = &rest[1..];
        let end = after_at
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(after_at.len());
        if end == 0 {
            break;
        }
        rest = after_at[end..].trim_start();
    }
    let after_slash = rest.strip_prefix('/')?;
    if after_slash.is_empty()
        || after_slash.starts_with('/')
        || after_slash.starts_with(char::is_whitespace)
    {
        return None;
    }
    Some(rest)
}

/// Replaces each inline code span (a run of N backticks up to the next run of
/// exactly N) with a space. An unmatched run of backticks is kept as text.
/// `author (role)`, or just `author` when the message has no role tag.
fn author_tag(m: &Message) -> String {
    if m.role_tag.is_empty() {
        m.author.clone()
    } else {
        format!("{} ({})", m.author, m.role_tag)
    }
}

/// The shell command agents run to read a side thread, with tangent's own
/// path so it works when `tangent` isn't on `PATH` or is an older install.
fn read_thread_cmd() -> String {
    let exe = crate::exe().map(|p| p.to_string_lossy().into_owned());
    let exe = exe.unwrap_or_else(|_| "tangent".into());
    let plain = exe
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c));
    let exe = if plain {
        exe
    } else {
        crate::util::shell_quote(&exe)
    };
    format!("{exe} read-thread")
}

fn strip_inline_code(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let run_at = |i: usize| chars[i..].iter().take_while(|&&c| c == '`').count();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '`' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let n = run_at(i);
        let mut j = i + n;
        let mut close = None;
        while j < chars.len() {
            if chars[j] == '`' {
                let m = run_at(j);
                if m == n {
                    close = Some(j + m);
                    break;
                }
                j += m;
            } else {
                j += 1;
            }
        }
        match close {
            Some(end) => {
                out.push(' ');
                i = end;
            }
            None => {
                out.extend(&chars[i..i + n]);
                i += n;
            }
        }
    }
    out
}

/// Persists channels under `$XDG_STATE_HOME/tangent/channels/<id>.json`
/// with bulky tool traces split into `<id>.traces.json` so streaming saves
/// rewrite only the lightweight message/metadata file unless traces changed.
#[derive(Debug, Clone)]
pub struct ChannelStore {
    dir: PathBuf,
    saved_trace_revs: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, u64>>>,
}

/// Lightweight metadata for an archived channel in the switcher modal,
/// deserialized without allocating message bodies, tool calls, or traces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSummary {
    pub id: String,
    pub name: String,
    pub cwd: String,
    pub updated: u64,
}

impl ChannelSummary {
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            "tangent"
        } else {
            self.name.trim()
        }
    }

    pub fn effective_cwd(&self) -> String {
        if !self.cwd.is_empty() {
            return self.cwd.clone();
        }
        std::env::current_dir()
            .ok()
            .and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

#[derive(Deserialize)]
struct MessageAuthorOnly {
    #[serde(default)]
    author: String,
}

#[derive(Deserialize)]
struct RawChannelSummary {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    updated: u64,
    #[serde(default)]
    draft: String,
    #[serde(default)]
    queued_inputs: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    messages: Vec<MessageAuthorOnly>,
}

impl RawChannelSummary {
    fn is_unused(&self) -> bool {
        let trimmed = self.name.trim();
        let default_name = trimmed.is_empty() || trimmed == "tangent";
        default_name
            && !self.messages.iter().any(|m| m.author != "system")
            && self.draft.trim().is_empty()
            && self.queued_inputs.is_empty()
    }
}

#[derive(Deserialize)]
struct ChannelUpdatedOnly {
    id: String,
    #[serde(default)]
    updated: u64,
}

fn create_private_dir_all(dir: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_private_file(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
        f.sync_data().ok();
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)?;
        Ok(())
    }
}

impl ChannelStore {
    pub fn at(dir: PathBuf) -> ChannelStore {
        ChannelStore {
            dir,
            saved_trace_revs: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
        }
    }

    pub fn locate() -> Result<ChannelStore> {
        let dir = state_dir().context("neither XDG_STATE_HOME nor HOME is set")?;
        Ok(ChannelStore::at(dir.join("channels")))
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        if !valid_key(id) {
            bail!("invalid channel ID {id:?}");
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    fn traces_path(&self, id: &str) -> Result<PathBuf> {
        if !valid_key(id) {
            bail!("invalid channel ID {id:?}");
        }
        Ok(self.dir.join(format!("{id}.traces.json")))
    }

    pub fn save(&self, state: &ChannelState) -> Result<()> {
        let path = self.path(&state.id)?;
        create_private_dir_all(&self.dir)?;
        let bytes = {
            let _guard = SkipStepsGuard::enter();
            serde_json::to_vec(state)?
        };
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        write_private_file(&tmp, &bytes)?;
        std::fs::rename(&tmp, &path)?;

        let has_traces = state.messages.iter().any(|m| !m.steps.is_empty());
        let last_saved = self
            .saved_trace_revs
            .lock()
            .ok()
            .and_then(|m| m.get(&state.id).copied());
        let traces_path = self.traces_path(&state.id)?;
        let need_trace_write =
            last_saved != Some(state.trace_rev) || (has_traces && !traces_path.exists());
        if need_trace_write {
            if has_traces {
                let traces: BTreeMap<u64, &[TraceStep]> = state
                    .messages
                    .iter()
                    .filter(|m| !m.steps.is_empty())
                    .map(|m| (m.id, m.steps.as_slice()))
                    .collect();
                let ttmp = traces_path.with_extension(format!("tmp-{}", std::process::id()));
                write_private_file(&ttmp, &serde_json::to_vec(&traces)?)?;
                std::fs::rename(&ttmp, &traces_path)?;
            } else if traces_path.exists() {
                let _ = std::fs::remove_file(&traces_path);
            }
            if let Ok(mut m) = self.saved_trace_revs.lock() {
                m.insert(state.id.clone(), state.trace_rev);
            }
        }
        Ok(())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let path = self.path(id)?;
        if let Ok(tp) = self.traces_path(id) {
            let _ = std::fs::remove_file(tp);
        }
        if let Ok(mut m) = self.saved_trace_revs.lock() {
            m.remove(id);
        }
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("deleting {}", path.display())),
        }
    }

    /// Channel `.json` paths in `self.dir` (excluding `workspace.json`,
    /// `*.traces.json`, and any filename stem listed in `skip_ids`).
    fn channel_files(&self, skip_ids: &[String]) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .map(|e| e.path())
            .filter(|path| {
                let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if path.extension().and_then(|e| e.to_str()) != Some("json")
                    || fname == "workspace.json"
                    || fname.ends_with(".traces.json")
                {
                    return false;
                }
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                    && skip_ids.iter().any(|id| id == stem)
                {
                    return false;
                }
                true
            })
            .collect()
    }

    /// Deletes persisted welcome-only unused channels that aren't currently open,
    /// returning the deleted channel IDs so callers can prune them from archives.
    pub fn prune_unused(&self, open_ids: &[String]) -> Vec<String> {
        let mut deleted = Vec::new();
        for path in self.channel_files(open_ids) {
            if let Ok(b) = std::fs::read(&path)
                && let Ok(raw) = serde_json::from_slice::<RawChannelSummary>(&b)
                && !open_ids.contains(&raw.id)
                && raw.is_unused()
                && self.delete(&raw.id).is_ok()
            {
                deleted.push(raw.id);
            }
        }
        deleted
    }

    fn workspace_path(&self) -> PathBuf {
        if self.dir.file_name().and_then(|s| s.to_str()) == Some("channels")
            && let Some(parent) = self.dir.parent()
        {
            parent.join("workspace.json")
        } else {
            self.dir.join("workspace.json")
        }
    }

    pub fn save_workspace(&self, ws: &WorkspaceManifest) -> Result<()> {
        let path = self.workspace_path();
        if let Some(parent) = path.parent() {
            create_private_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        write_private_file(&tmp, &serde_json::to_vec_pretty(ws)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn load_workspace(&self) -> Result<Option<WorkspaceManifest>> {
        let path = self.workspace_path();
        if !path.exists() {
            return Ok(None);
        }
        let b = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let ws: WorkspaceManifest =
            serde_json::from_slice(&b).with_context(|| format!("parsing {}", path.display()))?;
        Ok(Some(ws))
    }

    pub fn load(&self, id: &str) -> Result<ChannelState> {
        let path = self.path(id)?;
        let b = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let mut st: ChannelState =
            serde_json::from_slice(&b).with_context(|| format!("parsing {}", path.display()))?;
        let mut loaded_split_traces = false;
        if let Ok(tpath) = self.traces_path(id)
            && tpath.exists()
            && let Ok(tb) = std::fs::read(&tpath)
            && let Ok(mut traces) = serde_json::from_slice::<BTreeMap<u64, Vec<TraceStep>>>(&tb)
        {
            loaded_split_traces = true;
            for m in &mut st.messages {
                if m.steps.is_empty()
                    && let Some(steps) = traces.remove(&m.id)
                {
                    m.steps = steps;
                }
            }
        }
        if loaded_split_traces && let Ok(mut m) = self.saved_trace_revs.lock() {
            m.insert(st.id.clone(), st.trace_rev);
        }
        for m in &mut st.messages {
            if m.streaming {
                m.streaming = false;
                st.interrupted = true;
                if m.text.trim().is_empty() {
                    m.text = "[interrupted by shutdown — reply to resume]".into();
                } else {
                    m.text
                        .push_str("\n[interrupted by shutdown — reply to resume]");
                }
            }
        }
        Ok(st)
    }

    /// Lists non-unused archived channels (skipping `skip_ids` before reading
    /// from disk) using a lightweight deserializer that skips message bodies
    /// and trace payloads.
    pub fn list_archived_summaries(&self, skip_ids: &[String]) -> Result<Vec<ChannelSummary>> {
        let mut out = Vec::new();
        for path in self.channel_files(skip_ids) {
            if let Ok(b) = std::fs::read(&path)
                && let Ok(raw) = serde_json::from_slice::<RawChannelSummary>(&b)
                && !skip_ids.iter().any(|id| id == &raw.id)
                && !raw.is_unused()
            {
                out.push(ChannelSummary {
                    id: raw.id,
                    name: raw.name,
                    cwd: raw.cwd,
                    updated: raw.updated,
                });
            }
        }
        out.sort_by_key(|s| std::cmp::Reverse(s.updated));
        Ok(out)
    }

    /// The channel named by `id`, else `$TANGENT_CHANNEL` (set for every agent
    /// turn), else the most recently updated one.
    pub fn load_for_cli(&self, id: Option<&str>) -> Result<ChannelState> {
        let env = std::env::var("TANGENT_CHANNEL")
            .ok()
            .filter(|s| !s.is_empty());
        let id = match id.map(str::to_string).or(env) {
            Some(id) => id,
            None => self.latest()?.context("no saved channels yet")?,
        };
        self.load(&id)
    }

    /// Most recently updated channel ID, for `tangent -c`.
    pub fn latest(&self) -> Result<Option<String>> {
        let mut best: Option<(u64, String)> = None;
        for path in self.channel_files(&[]) {
            if let Ok(b) = std::fs::read(&path)
                && let Ok(st) = serde_json::from_slice::<ChannelUpdatedOnly>(&b)
                && best.as_ref().is_none_or(|(t, _)| st.updated > *t)
            {
                best = Some((st.updated, st.id));
            }
        }
        Ok(best.map(|(_, id)| id))
    }
}

fn binary_on_path(bin: &str) -> bool {
    let p = std::path::Path::new(bin);
    if bin.contains(std::path::MAIN_SEPARATOR) {
        return p.is_file();
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(bin).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_routing_and_mentions() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        assert_eq!(st.resolve_user_targets("hello"), vec!["claude"]);
        assert_eq!(
            st.resolve_user_targets("@gemini review this"),
            vec!["gemini"]
        );
        assert_eq!(
            st.resolve_user_targets("@all design options"),
            vec!["claude", "chatgpt", "gemini"]
        );
        // Email address should not trigger a mention.
        assert_eq!(
            st.resolve_user_targets("mail me at a@gemini.com"),
            vec!["claude"]
        );

        // Switching default to `last` and explicit member target.
        st.set_default("last").unwrap();
        st.last_addressed = Some("gemini".into());
        assert_eq!(st.resolve_user_targets("follow up"), vec!["gemini"]);

        st.set_default("gemini").unwrap();
        assert_eq!(st.default_label(), "gemini");
        assert_eq!(st.resolve_user_targets("follow up"), vec!["gemini"]);

        // Handing over write baton makes gemini the sole writer.
        st.set_writer("gemini").unwrap();
        assert_eq!(st.writer, "gemini");
        assert!(st.can_write("gemini"));
        assert!(!st.can_write("claude"));
    }

    #[test]
    fn main_prompt_labels_thread_messages_also_sent_to_main() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        let root = st.push_message("claude", "✎", "Root answer about X", None, false, false);
        st.push_message("you", "", "Sending this back", Some(root), true, false);
        st.push_message(
            "you",
            "",
            "private thread chatter",
            Some(root),
            false,
            false,
        );
        let reply = st.push_message("claude", "✎", "Thread answer", Some(root), true, false);

        let prompt = st.build_turn_prompt("claude", None, reply);
        assert!(
            prompt.contains(
                "[you · from side thread #1 on claude: \"Root answer about X\"]: Sending this back"
            ),
            "{prompt}"
        );
        assert!(
            prompt.contains(
                "[claude (✎) · from side thread #1 on claude: \"Root answer about X\"]: Thread answer"
            ),
            "{prompt}"
        );
        assert!(!prompt.contains("private thread chatter"), "{prompt}");
        assert!(
            prompt.contains("[claude (✎)]: Root answer about X"),
            "{prompt}"
        );

        // `/post` copies an answer into main; it names its thread too.
        let posted = st.push_message("gemini", "posted from thread", "Posted", None, false, false);
        st.get_msg_mut(posted).unwrap().posted_from = Some(root);
        let prompt = st.build_turn_prompt("claude", None, posted);
        assert!(
            prompt.contains(
                "[gemini (posted from thread) · from side thread #1 on claude: \"Root answer about X\"]: Posted"
            ),
            "{prompt}"
        );
    }

    #[test]
    fn read_thread_prints_the_whole_thread_from_any_of_its_messages() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        let root = st.push_message("gemini", "", "Ready to help", None, false, false);
        let q = st.push_message(
            "you",
            "",
            "The footer is misaligned.",
            Some(root),
            false,
            false,
        );
        st.push_message(
            "claude",
            "✎",
            "Plan: reserve a row.",
            Some(root),
            false,
            false,
        );
        st.push_message(
            "you",
            "",
            "@claude work on this fix.",
            Some(root),
            true,
            false,
        );
        let other = st.push_message("you", "", "unrelated main chatter", None, false, false);

        let t = st.thread_transcript(root).unwrap();
        assert_eq!(
            st.thread_transcript(q).unwrap(),
            t,
            "a reply resolves to its thread"
        );
        assert!(
            t.starts_with(&format!("Side thread #{root} in channel {}", st.id)),
            "{t}"
        );
        assert!(t.contains("[gemini]: Ready to help"), "{t}");
        assert!(t.contains("[you]: The footer is misaligned."), "{t}");
        assert!(t.contains("[claude (✎)]: Plan: reserve a row."), "{t}");
        assert!(
            t.contains("[you · also sent to main]: @claude work on this fix."),
            "{t}"
        );
        assert!(!t.contains("unrelated"), "{t}");
        assert!(
            !t.contains("from side thread"),
            "no thread tags inside the thread: {t}"
        );

        let e = st.thread_transcript(other).unwrap_err().to_string();
        assert!(e.contains("has no side thread"), "{e}");
        assert!(st.thread_transcript(999).is_err());
    }

    #[test]
    fn main_briefing_says_how_to_read_a_side_thread() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        let m = st.push_message("you", "", "hi", None, false, false);
        let prompt = st.build_turn_prompt("claude", None, m);
        assert!(prompt.contains("from side thread #N"), "{prompt}");
        assert!(prompt.contains(" read-thread N`"), "{prompt}");
    }

    #[test]
    fn handoffs_only_come_from_plain_prose() {
        let st = ChannelState::from_config(&ChannelConfig::default());
        let h = |t: &str| st.handoff_mentions(t, Some("claude"));
        assert_eq!(h("Thanks @gemini, please review."), vec!["gemini"]);
        assert_eq!(h("> @gemini said this\nNoted."), Vec::<String>::new());
        assert_eq!(h("Type `@gemini` to mention."), Vec::<String>::new());
        assert_eq!(h("Use ``a ` @gemini`` here."), Vec::<String>::new());
        assert_eq!(h("```\n@gemini\n```\nDone."), Vec::<String>::new());
        assert_eq!(
            h("~~~text\n@gemini\n```\n@gemini\n~~~\nDone."),
            Vec::<String>::new()
        );
        assert_eq!(h("```\n@gemini\n```\n@gemini over to you"), vec!["gemini"]);
        assert_eq!(h("An unmatched ` then @gemini"), vec!["gemini"]);
        assert_eq!(h("@claude talking to myself"), Vec::<String>::new());
        // User routing still sees every mention.
        assert_eq!(st.resolve_user_targets("> @gemini"), vec!["gemini"]);
    }

    #[test]
    fn store_round_trip_and_latest() {
        let d = std::env::temp_dir().join(format!("tangent-ch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let store = ChannelStore::at(d);
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        st.push_message("you", "", "hi channel", None, false, false);
        store.save(&st).unwrap();
        assert_eq!(store.latest().unwrap().as_deref(), Some(st.id.as_str()));
        let loaded = store.load(&st.id).unwrap();
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].text, "hi channel");
    }

    #[test]
    fn build_turn_prompt_keeps_interleaved_messages_and_hides_own_resumed_replies() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        st.members.get_mut("claude").unwrap().session_id = Some("s-1".into());
        let msg_a = st.push_message("you", "", "first request", None, false, false);
        let msg_b = st.push_message("you", "", "second queued request", None, false, false);
        // Turn A starts, marks seen up to msg_a, and posts reply C with id > msg_b.
        st.mark_briefed("claude", msg_a);
        let reply_c = st.push_message("claude", "✎", "reply to A", None, false, false);
        assert!(reply_c > msg_b);
        // Next turn for B (or up to reply_c) sees msg_b and omits claude's own reply_c.
        let prompt = st.build_turn_prompt("claude", None, reply_c);
        assert!(prompt.contains("second queued request"), "{prompt}");
        assert!(!prompt.contains("reply to A"), "{prompt}");
        assert!(!prompt.contains("first request"), "{prompt}");

        // Its own thread answers come from a separate thread session, so the
        // main session still needs them when sent back or `/post`ed.
        st.mark_briefed("claude", reply_c);
        let root = st.push_message("you", "", "side question", None, false, false);
        st.mark_briefed("claude", root);
        st.push_message("claude", "", "sent back answer", Some(root), true, false);
        let posted = st.push_message(
            "claude",
            "posted from thread",
            "posted answer",
            None,
            false,
            false,
        );
        st.get_msg_mut(posted).unwrap().posted_from = Some(root);
        let prompt = st.build_turn_prompt("claude", None, posted);
        assert!(prompt.contains("sent back answer"), "{prompt}");
        assert!(prompt.contains("posted answer"), "{prompt}");
    }

    #[test]
    fn workspace_manifest_and_interrupted_turn_recovery() {
        let d = std::env::temp_dir().join(format!("tangent-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let store = ChannelStore::at(d.join("channels"));
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        st.name = "auth".into();
        st.draft = "unsent draft".into();
        st.queued_inputs.push(QueuedMessage {
            text: "queued follow-up".into(),
            thread_root: None,
            also_in_main: false,
            targets: vec!["claude".into()],
        });
        // Simulate a crash while a message was streaming.
        st.push_message("claude", "✎", "partial work", None, false, true);
        store.save(&st).unwrap();

        let ws = WorkspaceManifest {
            version: 1,
            open_channels: vec![st.id.clone()],
            active_channel: st.id.clone(),
            archived_channels: vec![],
            dnd: true,
        };
        store.save_workspace(&ws).unwrap();

        let loaded_ws = store.load_workspace().unwrap().unwrap();
        assert_eq!(loaded_ws, ws);

        let loaded = store.load(&st.id).unwrap();
        assert!(
            loaded.interrupted,
            "streaming message on disk must flag interrupted"
        );
        assert!(!loaded.messages[0].streaming);
        assert!(loaded.messages[0].text.contains("interrupted by shutdown"));
        assert_eq!(loaded.draft, "unsent draft");
        assert_eq!(loaded.queued_inputs.len(), 1);
        assert_eq!(loaded.queued_inputs[0].text, "queued follow-up");
    }

    #[test]
    fn dynamic_add_member_and_auto_name() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        st.name.clear();
        st.maybe_auto_name("@claude fix auth cookie bug now");
        assert_eq!(st.name, "fix-auth-cookie");
        let msg = st
            .add_member("reviewer", MemberKind::Claude, "sonnet".into())
            .unwrap();
        assert!(msg.contains("@reviewer"));
        assert!(st.members["reviewer"].enabled);
        assert!(!st.can_write("reviewer"));
    }

    #[test]
    fn prune_missing_clis_promotes_installed_provider_and_never_empties_team() {
        // Only `agy` installed -> disables `claude` & `chatgpt`, hands baton to `gemini`.
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        let disabled = st.prune_missing_clis_with(|bin| bin == "agy");
        assert_eq!(disabled, vec!["chatgpt", "claude"]);
        assert!(!st.members["claude"].enabled);
        assert!(!st.members["chatgpt"].enabled);
        assert!(st.members["gemini"].enabled);
        assert_eq!(st.writer, "gemini");

        // Only `claude` installed -> disables `chatgpt` & `gemini`, keeps `claude` as writer.
        let mut st2 = ChannelState::from_config(&ChannelConfig::default());
        let disabled2 = st2.prune_missing_clis_with(|bin| bin == "claude");
        assert_eq!(disabled2, vec!["chatgpt", "gemini"]);
        assert!(st2.members["claude"].enabled);
        assert!(!st2.members["chatgpt"].enabled);
        assert!(!st2.members["gemini"].enabled);
        assert_eq!(st2.writer, "claude");

        // Zero binaries found -> never disables everyone.
        let mut st3 = ChannelState::from_config(&ChannelConfig::default());
        let disabled3 = st3.prune_missing_clis_with(|_| false);
        assert!(disabled3.is_empty());
        assert_eq!(st3.active_members().len(), 3);

        // Existing saved channel missing `chatgpt` picks it up automatically once
        // `codex` is on PATH, but respects explicit `/remove` (enabled: false).
        let cfg = ChannelConfig::default();
        let mut saved = ChannelState::from_config(&cfg);
        saved.members.remove("chatgpt");
        saved.remove_member("gemini").unwrap();
        let added = saved
            .sync_installed_defaults_with(&cfg, |bin| matches!(bin, "claude" | "agy" | "codex"));
        assert_eq!(added, vec!["chatgpt"]);
        assert!(saved.members["chatgpt"].enabled);
        assert!(
            !saved.members["gemini"].enabled,
            "explicitly removed seat stays disabled"
        );

        // `/add chatgpt` uses the default `chatgpt` handle when absent, then
        // picks a scientist name for a second instance.
        saved.members.remove("chatgpt");
        let first = saved
            .add_member("", MemberKind::Chatgpt, String::new())
            .unwrap();
        assert!(first.contains("@chatgpt (chatgpt"), "{first}");
        let second = saved
            .add_member("", MemberKind::Chatgpt, String::new())
            .unwrap();
        assert!(!second.contains("@chatgpt "), "{second}");
    }

    #[test]
    fn auto_named_add_picks_unique_global_scientists_and_remove_hands_off_baton() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        let msg1 = st
            .add_member("", MemberKind::Claude, String::new())
            .unwrap();
        let msg2 = st.add_member("", MemberKind::Gemini, "pro".into()).unwrap();
        assert!(msg1.contains("(claude, read-only)"), "{msg1}");
        assert!(msg2.contains("(gemini --model pro, read-only)"), "{msg2}");

        let added: Vec<String> = st
            .active_members()
            .into_iter()
            .map(|m| m.name.clone())
            .filter(|n| !matches!(n.as_str(), "claude" | "gemini" | "chatgpt"))
            .collect();
        assert_eq!(added.len(), 2, "two distinct auto-named agents added");
        assert_ne!(added[0], added[1]);
        assert!(SCIENTIST_NAMES.contains(&added[0].as_str()));
        assert!(SCIENTIST_NAMES.contains(&added[1].as_str()));

        // Pool includes Indian and Chinese mathematicians/scientists.
        assert!(SCIENTIST_NAMES.contains(&"ramanujan"));
        assert!(SCIENTIST_NAMES.contains(&"aryabhata"));
        assert!(SCIENTIST_NAMES.contains(&"youyou"));
        assert!(SCIENTIST_NAMES.contains(&"chongzhi"));

        // Grant baton to an added agent, then remove it -> baton safely moves on.
        st.set_writer(&added[0]).unwrap();
        let rm = st.remove_member(&added[0]).unwrap();
        assert!(rm.contains("write baton"), "{rm}");
        assert!(!st.members[&added[0]].enabled);
        assert_ne!(st.writer, added[0]);
    }

    #[test]
    fn build_turn_prompt_delivers_peer_reply_that_finished_after_last_seen_id() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        st.members.get_mut("gemini").unwrap().session_id = Some("g-1".into());
        st.members.get_mut("claude").unwrap().session_id = Some("c-1".into());

        // User asks Claude for a plan; Claude starts streaming (msg id = claude_reply).
        let ask_claude = st.push_message("you", "", "@claude plan detach", None, false, false);
        let claude_reply = st.push_message("claude", "", "", None, false, true);
        st.mark_briefed("claude", ask_claude);

        // While Claude is still streaming, user messages Gemini.
        let ask_gemini = st.push_message("you", "", "@gemini optimize perf", None, false, false);
        let p1 = st.build_turn_prompt("gemini", None, ask_gemini);
        assert!(p1.contains("@claude plan detach"), "{p1}");
        assert!(p1.contains("@gemini optimize perf"), "{p1}");
        st.mark_briefed("gemini", ask_gemini);
        assert_eq!(st.members["gemini"].deferred_seen_ids, vec![claude_reply]);

        // Another Gemini turn while Claude is STILL streaming keeps claude_reply deferred.
        let follow1 = st.push_message("you", "", "@gemini status?", None, false, false);
        let p2 = st.build_turn_prompt("gemini", None, follow1);
        assert!(p2.contains("@gemini status?"), "{p2}");
        st.mark_briefed("gemini", follow1);
        assert_eq!(st.members["gemini"].deferred_seen_ids, vec![claude_reply]);

        // Claude finishes streaming its earlier message (id < gemini.last_seen_id).
        {
            let m = st.get_msg_mut(claude_reply).unwrap();
            m.text = "Native detach plan: Unix socket daemon.".into();
            m.streaming = false;
        }

        // Next Gemini turn receives Claude's finished reply exactly once, in order.
        let follow2 = st.push_message(
            "you",
            "",
            "@gemini review claude's plan",
            None,
            false,
            false,
        );
        let p3 = st.build_turn_prompt("gemini", None, follow2);
        assert!(
            p3.contains("Native detach plan: Unix socket daemon."),
            "{p3}"
        );
        assert!(p3.contains("@gemini review claude's plan"), "{p3}");
        let idx_claude = p3.find("Native detach plan").unwrap();
        let idx_user = p3.find("review claude's plan").unwrap();
        assert!(
            idx_claude < idx_user,
            "peer reply must precede newer message"
        );
        st.mark_briefed("gemini", follow2);
        assert!(st.members["gemini"].deferred_seen_ids.is_empty());

        // Subsequent turn does not re-send Claude's reply.
        let follow3 = st.push_message("you", "", "@gemini next step", None, false, false);
        let p4 = st.build_turn_prompt("gemini", None, follow3);
        assert!(!p4.contains("Native detach plan"), "{p4}");
        assert!(p4.contains("@gemini next step"), "{p4}");
    }

    #[test]
    fn native_slash_command_defers_backlog_and_role_update_to_next_normal_turn() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        st.members.get_mut("claude").unwrap().session_id = Some("c-1".into());
        st.members.get_mut("gemini").unwrap().session_id = Some("g-1".into());

        // Initial normal turn briefs Claude as writer.
        let m0 = st.push_message("you", "", "@claude hello", None, false, false);
        let _ = st.build_turn_prompt("claude", None, m0);
        st.mark_briefed("claude", m0);

        // Role changes (writer moves to gemini) and several backlog messages pile up
        // while Claude is idle.
        st.set_writer("gemini").unwrap();
        let b1 = st.push_message("you", "", "@gemini fix bug A", None, false, false);
        let b2 = st.push_message("gemini", "✎", "Fixed bug A.", None, false, false);

        // User sends `@claude //usage` (unwrapped to `@claude /usage`): must send
        // ONLY `/usage` with no backlog and no `[Channel update: ...]`.
        let cmd1 = st.push_message("you", "", "@claude /usage", None, false, false);
        assert_eq!(st.build_turn_prompt("claude", None, cmd1), "/usage");
        st.mark_briefed("claude", cmd1);
        let _cmd1_reply = st.push_message("claude", "", "3% used", None, false, false);
        assert_eq!(st.members["claude"].deferred_seen_ids, vec![b1, b2]);

        // A second native command in a row (`@claude //compact`) still sends ONLY
        // `/compact` and keeps the earlier backlog deferred.
        let cmd2 = st.push_message("you", "", "@claude /compact", None, false, false);
        assert_eq!(st.build_turn_prompt("claude", None, cmd2), "/compact");
        st.mark_briefed("claude", cmd2);
        let _cmd2_reply = st.push_message("claude", "", "Compacted.", None, false, false);
        assert_eq!(st.members["claude"].deferred_seen_ids, vec![b1, b2]);

        // Next normal turn gets the pending `[Channel update: ...]`, the deferred
        // backlog in chronological order, and the new message — without re-sending
        // `/usage` or `/compact`.
        let normal1 = st.push_message("you", "", "@claude review bug A", None, false, false);
        let prompt = st.build_turn_prompt("claude", None, normal1);
        assert!(
            prompt.contains("[Channel update: you are now @claude (claude, read-only"),
            "{prompt}"
        );
        assert!(prompt.contains("@gemini fix bug A"), "{prompt}");
        assert!(prompt.contains("Fixed bug A."), "{prompt}");
        assert!(prompt.contains("@claude review bug A"), "{prompt}");
        assert!(!prompt.contains("/usage"), "{prompt}");
        assert!(!prompt.contains("/compact"), "{prompt}");
        let i1 = prompt.find("fix bug A").unwrap();
        let i2 = prompt.find("Fixed bug A.").unwrap();
        let i3 = prompt.find("review bug A").unwrap();
        assert!(i1 < i2 && i2 < i3, "chronological order:\n{prompt}");
        st.mark_briefed("claude", normal1);
        assert!(st.members["claude"].deferred_seen_ids.is_empty());

        // Turn after that delivers only the new message (no duplicate backlog or update).
        let normal2 = st.push_message("you", "", "@claude ship it", None, false, false);
        let prompt2 = st.build_turn_prompt("claude", None, normal2);
        assert!(!prompt2.contains("[Channel update:"), "{prompt2}");
        assert!(!prompt2.contains("Fixed bug A."), "{prompt2}");
        assert_eq!(prompt2, "[you]: @claude ship it");
    }

    #[test]
    fn native_slash_command_on_brand_new_seat_preserves_initial_briefing() {
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        let cmd = st.push_message("you", "", "@claude /usage", None, false, false);
        assert_eq!(st.build_turn_prompt("claude", None, cmd), "/usage");
        st.mark_briefed("claude", cmd);
        assert!(st.members["claude"].last_briefed.is_none());

        // Even after Claude receives a session_id from `/usage`, its first normal
        // turn still delivers the full initial channel briefing.
        st.members.get_mut("claude").unwrap().session_id = Some("c-new".into());
        let first = st.push_message("you", "", "@claude hi", None, false, false);
        let prompt = st.build_turn_prompt("claude", None, first);
        assert!(prompt.contains("[tangent channel briefing]"), "{prompt}");
        assert!(prompt.contains("[you]: @claude hi"), "{prompt}");
        assert!(!prompt.contains("/usage"), "{prompt}");
    }

    #[test]
    fn split_trace_storage_round_trips_and_skips_unchanged_trace_writes() {
        let dir = std::env::temp_dir().join(format!("tangent-split-traces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ChannelStore::at(dir.clone());
        let mut st = ChannelState::from_config(&ChannelConfig::default());
        let id = st.push_message("claude", "✎", "Done.", None, false, false);
        st.get_msg_mut(id).unwrap().steps.push(TraceStep::Thinking {
            text: "deep analysis".into(),
            tokens: 42,
        });
        st.bump_trace_rev();
        store.save(&st).unwrap();

        let main_json = std::fs::read_to_string(dir.join(format!("{}.json", st.id))).unwrap();
        let traces_path = dir.join(format!("{}.traces.json", st.id));
        assert!(
            !main_json.contains("deep analysis"),
            "main channel JSON must not embed bulky traces"
        );
        assert!(traces_path.exists());

        // Subsequent save with unchanged trace_rev skips rewriting traces file.
        let before_mtime = std::fs::metadata(&traces_path).unwrap().modified().unwrap();
        st.draft = "typing".into();
        store.save(&st).unwrap();
        assert_eq!(
            std::fs::metadata(&traces_path).unwrap().modified().unwrap(),
            before_mtime
        );

        // Reload re-attaches traces cleanly and archived summaries ignore .traces.json.
        let loaded = store.load(&st.id).unwrap();
        assert_eq!(loaded.get_msg(id).unwrap().steps.len(), 1);
        let summaries = store.list_archived_summaries(&[]).unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, st.id);

        store.delete(&st.id).unwrap();
        assert!(!traces_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
