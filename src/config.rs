//! `config.toml`: channel members, routing defaults and keys.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum MemberKind {
    #[default]
    Claude,
    Gemini,
    Chatgpt,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelMemberConfig {
    pub kind: MemberKind,
    /// CLI executable + base args (defaults to `["claude"]` or `["agy"]`).
    pub command: Vec<String>,
    /// Optional `--model` value (e.g. `"sonnet"` or `"flash"`).
    pub model: String,
    /// Agent-native options, keyed by CLI flag (without `--`) or ACP session
    /// config id (e.g. `effort = "high"`, `thought_level = "xhigh"`). `"true"`
    /// passes a bare flag; `/opt <member>` lists what each agent supports.
    #[serde(deserialize_with = "scalar_map")]
    pub options: BTreeMap<String, String>,
    /// Raw arguments appended to the launch command (after `acp` for `agy`).
    pub extra_args: Vec<String>,
}

impl Default for ChannelMemberConfig {
    fn default() -> Self {
        ChannelMemberConfig {
            kind: MemberKind::Claude,
            command: Vec::new(),
            model: String::new(),
            options: BTreeMap::new(),
            extra_args: Vec::new(),
        }
    }
}

/// Accepts `key = "v"`, `key = true` or `key = 2.5` in `options` tables.
fn scalar_map<'de, D>(d: D) -> std::result::Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = BTreeMap::<String, toml::Value>::deserialize(d)?;
    raw.into_iter()
        .map(|(k, v)| {
            let v = match v {
                toml::Value::String(s) => s,
                toml::Value::Boolean(b) => b.to_string(),
                toml::Value::Integer(i) => i.to_string(),
                toml::Value::Float(f) => f.to_string(),
                other => {
                    return Err(serde::de::Error::custom(format!(
                        "option `{k}` must be a string, number or bool (got {})",
                        other.type_str()
                    )));
                }
            };
            Ok((k.trim_start_matches('-').to_string(), v))
        })
        .collect()
}

impl ChannelMemberConfig {
    pub fn resolved_command(&self) -> Vec<String> {
        if !self.command.is_empty() {
            return self.command.clone();
        }
        match self.kind {
            MemberKind::Claude => vec!["claude".into()],
            MemberKind::Gemini => vec!["agy".into()],
            MemberKind::Chatgpt => vec!["codex".into()],
        }
    }
}

/// Default key family for `[channel.keys]`. `ctrl` works on every terminal
/// as-is (including stock macOS and SSH from a Mac); `alt` keeps Ctrl free for
/// the shell and editor but needs Option-as-Meta on macOS.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum KeyPreset {
    #[default]
    Ctrl,
    Alt,
}

/// Channel shortcuts. `preset` picks the defaults; any key set explicitly in
/// `[channel.keys]` overrides it (`""` or `"none"` unbinds).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(from = "RawChannelKeys")]
pub struct ChannelKeys {
    pub preset: KeyPreset,
    /// Prefix key for chords that work even inside `/sh` (and Vim within it).
    pub prefix: String,
    /// Cycle forward through open channels (`ctrl-n` / `alt-n`).
    pub next_channel: String,
    /// Cycle backward through open channels (`ctrl-p` / `alt-p`).
    pub prev_channel: String,
    /// Toggle to the last visited open channel (`ctrl-^` / `alt--`).
    pub last_channel: String,
    /// Open fuzzy channel switcher modal (`ctrl-k` / `alt-k`).
    pub channels: String,
    /// Open threads switcher modal (`ctrl-l` / `alt-l`).
    pub threads: String,
    /// Cycle permission mode: accept-edits → auto → yolo (`shift-tab`).
    pub cycle_mode: String,
    /// Send message immediately mid-turn (`ctrl-j` / `alt-enter`).
    pub send_immediately: String,
    /// Open/toggle Tangerine HUD dispatch or inline panel (`ctrl-t` /
    /// `alt-t`; the `ctrl` preset also accepts Ctrl-Space unless rebound).
    pub tangerine: String,
    /// Toggle expanded thinking & tool trace (`ctrl-o` / `alt-o`).
    pub trace: String,
}

impl ChannelKeys {
    pub fn for_preset(preset: KeyPreset) -> Self {
        let alt = preset == KeyPreset::Alt;
        let pick = |c: &str, a: &str| -> String { if alt { a } else { c }.into() };
        ChannelKeys {
            preset,
            prefix: "ctrl-\\".into(),
            next_channel: pick("ctrl-n", "alt-n"),
            prev_channel: pick("ctrl-p", "alt-p"),
            last_channel: pick("ctrl-^", "alt--"),
            channels: pick("ctrl-k", "alt-k"),
            threads: pick("ctrl-l", "alt-l"),
            cycle_mode: "shift-tab".into(),
            send_immediately: pick("ctrl-j", "alt-enter"),
            tangerine: pick("ctrl-t", "alt-t"),
            trace: pick("ctrl-o", "alt-o"),
        }
    }
}

impl Default for ChannelKeys {
    fn default() -> Self {
        ChannelKeys::for_preset(KeyPreset::default())
    }
}

/// `[channel.keys]` as written, so explicit keys can override the preset.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawChannelKeys {
    preset: KeyPreset,
    prefix: Option<String>,
    next_channel: Option<String>,
    prev_channel: Option<String>,
    last_channel: Option<String>,
    channels: Option<String>,
    threads: Option<String>,
    cycle_mode: Option<String>,
    send_immediately: Option<String>,
    tangerine: Option<String>,
    trace: Option<String>,
}

impl From<RawChannelKeys> for ChannelKeys {
    fn from(raw: RawChannelKeys) -> Self {
        let base = ChannelKeys::for_preset(raw.preset);
        ChannelKeys {
            preset: raw.preset,
            prefix: raw.prefix.unwrap_or(base.prefix),
            next_channel: raw.next_channel.unwrap_or(base.next_channel),
            prev_channel: raw.prev_channel.unwrap_or(base.prev_channel),
            last_channel: raw.last_channel.unwrap_or(base.last_channel),
            channels: raw.channels.unwrap_or(base.channels),
            threads: raw.threads.unwrap_or(base.threads),
            cycle_mode: raw.cycle_mode.unwrap_or(base.cycle_mode),
            send_immediately: raw.send_immediately.unwrap_or(base.send_immediately),
            tangerine: raw.tangerine.unwrap_or(base.tangerine),
            trace: raw.trace.unwrap_or(base.trace),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelKeyBase {
    Char(char),
    Enter,
    Tab,
    BackTab,
    Space,
    Esc,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Backspace,
    Delete,
    Home,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChannelKeySpec {
    pub base: ChannelKeyBase,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// Parses a `[channel.keys]` binding such as `"alt-n"`, `"alt--"`, `"ctrl-k"`,
/// `"ctrl-space"`, `"shift-tab"`, `"ctrl-tab"`, `"alt-enter"`, or `""`/`"none"`
/// to unbind. Rejects terminal-broken combos (`alt-[`, `ctrl-[`).
pub fn parse_channel_key(spec: &str) -> Result<Option<ChannelKeySpec>> {
    let raw = spec.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut rest = raw;

    loop {
        let lower = rest.to_ascii_lowercase();
        let next = if let Some(r) = lower
            .strip_prefix("ctrl-")
            .or_else(|| lower.strip_prefix("ctrl+"))
        {
            ctrl = true;
            &rest[rest.len() - r.len()..]
        } else if let Some(r) = lower
            .strip_prefix("c-")
            .or_else(|| lower.strip_prefix("c+"))
        {
            ctrl = true;
            &rest[rest.len() - r.len()..]
        } else if let Some(r) = lower
            .strip_prefix("alt-")
            .or_else(|| lower.strip_prefix("alt+"))
        {
            alt = true;
            &rest[rest.len() - r.len()..]
        } else if let Some(r) = lower
            .strip_prefix("m-")
            .or_else(|| lower.strip_prefix("m+"))
        {
            alt = true;
            &rest[rest.len() - r.len()..]
        } else if let Some(r) = lower
            .strip_prefix("shift-")
            .or_else(|| lower.strip_prefix("shift+"))
        {
            shift = true;
            &rest[rest.len() - r.len()..]
        } else if let Some(r) = lower
            .strip_prefix("s-")
            .or_else(|| lower.strip_prefix("s+"))
        {
            shift = true;
            &rest[rest.len() - r.len()..]
        } else {
            break;
        };
        if next.is_empty() {
            bail!("incomplete key binding {spec:?}");
        }
        rest = next;
    }

    let key_lc = rest.to_ascii_lowercase();
    let base = match key_lc.as_str() {
        "enter" | "return" | "cr" => ChannelKeyBase::Enter,
        "tab" => {
            if shift && !ctrl && !alt {
                ChannelKeyBase::BackTab
            } else {
                ChannelKeyBase::Tab
            }
        }
        "backtab" => {
            shift = true;
            ChannelKeyBase::BackTab
        }
        "space" => ChannelKeyBase::Space,
        "esc" | "escape" => ChannelKeyBase::Esc,
        "pageup" | "pgup" => ChannelKeyBase::PageUp,
        "pagedown" | "pgdn" => ChannelKeyBase::PageDown,
        "up" => ChannelKeyBase::Up,
        "down" => ChannelKeyBase::Down,
        "left" => ChannelKeyBase::Left,
        "right" => ChannelKeyBase::Right,
        "backspace" | "bs" => ChannelKeyBase::Backspace,
        "delete" | "del" => ChannelKeyBase::Delete,
        "home" => ChannelKeyBase::Home,
        "end" => ChannelKeyBase::End,
        _ if rest.chars().count() == 1 => {
            let ch = rest.chars().next().unwrap();
            let normalized = if ctrl || alt {
                ch.to_ascii_lowercase()
            } else {
                ch
            };
            ChannelKeyBase::Char(normalized)
        }
        _ => bail!("unknown key binding {spec:?}"),
    };

    if alt && !ctrl && base == ChannelKeyBase::Char('[') {
        bail!("alt-[ cannot be bound (sends ESC [, which is the terminal CSI prefix)");
    }
    if ctrl && !alt && base == ChannelKeyBase::Char('[') {
        bail!("ctrl-[ cannot be bound (that is Escape)");
    }
    if !ctrl && !alt && matches!(base, ChannelKeyBase::Char(_)) {
        bail!("channel shortcut {spec:?} must include ctrl- or alt- so it doesn't block typing");
    }

    Ok(Some(ChannelKeySpec {
        base,
        ctrl,
        alt,
        shift,
    }))
}

/// Concise UI display label for a `[channel.keys]` spec (e.g. `"shift-tab"` ->
/// `"S-Tab"`, `"ctrl-k"` -> `"Ctrl-K"`, `"alt-n"` -> `"Alt-n"`, `"ctrl-\\"` -> `"C-\\"`).
pub fn channel_key_label(spec: &str) -> String {
    let Ok(Some(parsed)) = parse_channel_key(spec) else {
        return String::new();
    };
    if parsed.base == ChannelKeyBase::BackTab && !parsed.ctrl && !parsed.alt {
        return "S-Tab".into();
    }
    if parsed.ctrl && !parsed.alt && !parsed.shift && parsed.base == ChannelKeyBase::Char('\\') {
        return "C-\\".into();
    }
    let mut parts: Vec<&str> = Vec::new();
    if parsed.ctrl {
        parts.push("Ctrl");
    }
    if parsed.alt {
        parts.push("Alt");
    }
    if parsed.shift && parsed.base != ChannelKeyBase::BackTab {
        parts.push("Shift");
    }
    let key = match parsed.base {
        ChannelKeyBase::Char(c) => {
            if parsed.ctrl && !parsed.alt && c.is_ascii_alphabetic() {
                c.to_ascii_uppercase().to_string()
            } else {
                c.to_string()
            }
        }
        ChannelKeyBase::Enter => "Enter".into(),
        ChannelKeyBase::Tab | ChannelKeyBase::BackTab => "Tab".into(),
        ChannelKeyBase::Space => "Space".into(),
        ChannelKeyBase::Esc => "Esc".into(),
        ChannelKeyBase::PageUp => "PgUp".into(),
        ChannelKeyBase::PageDown => "PgDn".into(),
        ChannelKeyBase::Up => "Up".into(),
        ChannelKeyBase::Down => "Down".into(),
        ChannelKeyBase::Left => "Left".into(),
        ChannelKeyBase::Right => "Right".into(),
        ChannelKeyBase::Backspace => "Backspace".into(),
        ChannelKeyBase::Delete => "Del".into(),
        ChannelKeyBase::Home => "Home".into(),
        ChannelKeyBase::End => "End".into(),
    };
    if parts.is_empty() {
        key
    } else {
        format!("{}-{key}", parts.join("-"))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationConfig {
    /// Emit terminal OSC 9 / BEL alerts on background approvals and completions.
    pub terminal: bool,
    /// Optional command spawned on alerts (works even while detached).
    /// Receives `TANGENT_EVENT`, `TANGENT_CHANNEL`, `TANGENT_MEMBER`, `TANGENT_SUMMARY`.
    pub command: Vec<String>,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        NotificationConfig {
            terminal: true,
            command: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelConfig {
    /// Where unmentioned channel messages go: "last", "all", or a member name
    /// (e.g. "claude", "gemini").
    pub default: String,
    /// Maximum consecutive autonomous agent-to-agent @mention handoffs before
    /// pausing for the user.
    pub max_auto_hops: u8,
    /// Member starting with the single-writer edit baton.
    pub writer: String,
    /// Maximum side-by-side panes allowed in Agent View (default 2;
    /// automatically clamped to fit the terminal width).
    pub max_agent_panes: usize,
    /// Configurable channel keyboard shortcuts (`[channel.keys]`).
    pub keys: ChannelKeys,
    /// Terminal & custom hook notifications (`[channel.notifications]`).
    pub notifications: NotificationConfig,
    /// Member definitions keyed by handle (used for `@handle` mentions).
    pub members: BTreeMap<String, ChannelMemberConfig>,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        let mut members = BTreeMap::new();
        members.insert(
            "claude".into(),
            ChannelMemberConfig {
                kind: MemberKind::Claude,
                command: vec!["claude".into()],
                ..ChannelMemberConfig::default()
            },
        );
        members.insert(
            "gemini".into(),
            ChannelMemberConfig {
                kind: MemberKind::Gemini,
                command: vec!["agy".into()],
                ..ChannelMemberConfig::default()
            },
        );
        members.insert(
            "chatgpt".into(),
            ChannelMemberConfig {
                kind: MemberKind::Chatgpt,
                command: vec!["codex".into()],
                ..ChannelMemberConfig::default()
            },
        );
        ChannelConfig {
            default: "last".into(),
            max_auto_hops: 2,
            writer: "claude".into(),
            max_agent_panes: 2,
            keys: ChannelKeys::default(),
            notifications: NotificationConfig::default(),
            members,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub channel: ChannelConfig,
}

pub fn config_dir() -> Option<PathBuf> {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
        return Some(PathBuf::from(x).join("tangent"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/tangent"))
}

pub fn project_dir() -> PathBuf {
    PathBuf::from(".tangent")
}

/// Agent options a project-local config may set.
const PROJECT_OPTIONS: [&str; 2] = ["effort", "thought_level"];

impl Config {
    /// Defaults, then the user's file, then the project's.
    /// Security boundary: project-local `.tangent/config.toml` cannot inject or
    /// override executable commands (`channel.notifications.command`,
    /// `channel.members.*.command`, `channel.members.*.extra_args`). Most
    /// `channel.members.*.options` become CLI flags, some of which start
    /// programs (`mcp-config`, `settings` hooks), so only effort is kept.
    pub fn load(user: Option<&Path>, project: Option<&Path>) -> Result<Config> {
        let mut merged = toml::Table::new();
        if let Some(p) = user.filter(|p| p.exists()) {
            merge(&mut merged, read_table(p)?);
        }
        if let Some(p) = project.filter(|p| p.exists()) {
            let mut proj = read_table(p)?;
            if let Some(ch) = proj.get_mut("channel").and_then(|v| v.as_table_mut()) {
                if let Some(notif) = ch.get_mut("notifications").and_then(|v| v.as_table_mut()) {
                    notif.remove("command");
                }
                if let Some(members) = ch.get_mut("members").and_then(|v| v.as_table_mut()) {
                    for (_, member_val) in members.iter_mut() {
                        if let Some(tbl) = member_val.as_table_mut() {
                            tbl.remove("command");
                            tbl.remove("extra_args");
                            if let Some(opts) =
                                tbl.get_mut("options").and_then(|v| v.as_table_mut())
                            {
                                opts.retain(|k, _| PROJECT_OPTIONS.contains(&k));
                            }
                        }
                    }
                }
            }
            merge(&mut merged, proj);
        }
        if let Some(members) = merged
            .get_mut("channel")
            .and_then(|c| c.get_mut("members"))
            .and_then(|m| m.as_table_mut())
        {
            fill_built_in_members(members);
        }
        let cfg: Config = toml::Value::Table(merged)
            .try_into()
            .context("invalid config")?;
        cfg.validate_channel_keys()?;
        Ok(cfg)
    }

    pub fn load_default_paths() -> Result<Config> {
        let user = config_dir().map(|d| d.join("config.toml"));
        let project = project_dir().join("config.toml");
        Config::load(user.as_deref(), Some(&project))
    }

    fn validate_channel_keys(&self) -> Result<()> {
        let ck = &self.channel.keys;
        let mut seen: Vec<(ChannelKeySpec, &str)> = Vec::new();
        let bindings = [
            ("prefix", &ck.prefix),
            ("next_channel", &ck.next_channel),
            ("prev_channel", &ck.prev_channel),
            ("last_channel", &ck.last_channel),
            ("channels", &ck.channels),
            ("threads", &ck.threads),
            ("cycle_mode", &ck.cycle_mode),
            ("send_immediately", &ck.send_immediately),
            ("tangerine", &ck.tangerine),
            ("trace", &ck.trace),
        ];
        for (name, spec) in bindings {
            if let Some(parsed) =
                parse_channel_key(spec).with_context(|| format!("channel.keys.{name}"))?
            {
                if name == "prefix" && !parsed.ctrl {
                    bail!(
                        "channel.keys.prefix must be a ctrl key (like \"ctrl-\\\\\"), got {spec:?}"
                    );
                }
                if let Some((_, other)) = seen.iter().find(|(k, _)| *k == parsed) {
                    bail!("channel.keys.{name} and channel.keys.{other} are both {spec:?}");
                }
                seen.push((parsed, name));
            }
        }
        Ok(())
    }
}

fn read_table(p: &Path) -> Result<toml::Table> {
    let text = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
    toml::from_str(&text).with_context(|| format!("parsing {}", p.display()))
}

/// Entries without `kind` adjust the built-in agent of that name and leave the
/// other built-ins in place. Any entry with `kind` makes this the full list.
fn fill_built_in_members(members: &mut toml::Table) {
    let own_list = members.values().any(|m| m.get("kind").is_some());
    for name in ["claude", "gemini", "chatgpt"] {
        if own_list && !members.contains_key(name) {
            continue;
        }
        let entry = members
            .entry(name)
            .or_insert_with(|| toml::Table::new().into());
        if let Some(entry) = entry.as_table_mut() {
            entry.entry("kind").or_insert_with(|| name.into());
        }
    }
}

fn merge(base: &mut toml::Table, over: toml::Table) {
    for (k, v) in over {
        match (base.get_mut(&k), v) {
            (Some(toml::Value::Table(b)), toml::Value::Table(o)) => merge(b, o),
            (_, v) => {
                base.insert(k, v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tangent-cfg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn defaults_without_files() {
        let c = Config::load(None, None).unwrap();
        assert_eq!(c.channel.writer, "claude");
        assert_eq!(c.channel.max_auto_hops, 2);
    }

    #[test]
    fn project_overrides_user_per_field() {
        let d = tempdir("merge");
        let user = d.join("user.toml");
        let proj = d.join("proj.toml");
        std::fs::write(&user, "[channel]\nwriter = \"gemini\"\nmax_auto_hops = 5\n").unwrap();
        std::fs::write(&proj, "[channel]\nmax_auto_hops = 3\n").unwrap();
        let c = Config::load(Some(&user), Some(&proj)).unwrap();
        assert_eq!(c.channel.writer, "gemini", "nested tables merge per field");
        assert_eq!(c.channel.max_auto_hops, 3);
    }

    #[test]
    fn member_options_and_extra_args_parse_scalars() {
        let d = tempdir("opts");
        let p = d.join("config.toml");
        std::fs::write(
            &p,
            "[channel.members.claude]\nkind = \"claude\"\noptions = { effort = \"high\", \"--bare\" = true, max-budget-usd = 2.5 }\nextra_args = [\"--add-dir\", \"../lib\"]\n",
        )
        .unwrap();
        let cfg = Config::load(Some(&p), None).unwrap();
        let m = &cfg.channel.members["claude"];
        assert_eq!(m.options["effort"], "high");
        assert_eq!(m.options["bare"], "true", "leading dashes are stripped");
        assert_eq!(m.options["max-budget-usd"], "2.5");
        assert_eq!(m.extra_args, vec!["--add-dir", "../lib"]);
        std::fs::write(&p, "[channel.members.claude]\noptions = { effort = [1] }\n").unwrap();
        let err = format!("{:#}", Config::load(Some(&p), None).unwrap_err());
        assert!(err.contains("option `effort`"), "{err}");
    }

    #[test]
    fn unknown_keys_are_errors() {
        let d = tempdir("unknown");
        let p = d.join("config.toml");
        std::fs::write(&p, "agnet = \"claude\"\n").unwrap();
        assert!(Config::load(Some(&p), None).is_err());
    }

    #[test]
    fn key_presets_fill_defaults_and_explicit_keys_override() {
        let d = tempdir("presets");
        let p = d.join("config.toml");
        let c = Config::load(None, None).unwrap().channel.keys;
        assert_eq!(c.preset, KeyPreset::Ctrl);
        assert_eq!(
            (c.next_channel.as_str(), c.last_channel.as_str()),
            ("ctrl-n", "ctrl-^")
        );
        assert_eq!(
            (c.send_immediately.as_str(), c.tangerine.as_str()),
            ("ctrl-j", "ctrl-t")
        );

        std::fs::write(
            &p,
            "[channel.keys]\npreset = \"alt\"\nthreads = \"ctrl-l\"\n",
        )
        .unwrap();
        let c = Config::load(Some(&p), None).unwrap().channel.keys;
        assert_eq!(c.preset, KeyPreset::Alt);
        assert_eq!(c.channels, "alt-k");
        assert_eq!(c.threads, "ctrl-l", "explicit keys beat the preset");
        assert_eq!(
            (c.last_channel.as_str(), c.send_immediately.as_str()),
            ("alt--", "alt-enter")
        );
        assert_eq!(c.prefix, "ctrl-\\", "the prefix is shared");

        // A project file can switch presets without repeating keys.
        let proj = d.join("proj.toml");
        std::fs::write(&proj, "[channel.keys]\npreset = \"ctrl\"\n").unwrap();
        let c = Config::load(Some(&p), Some(&proj)).unwrap().channel.keys;
        assert_eq!(
            (c.channels.as_str(), c.threads.as_str()),
            ("ctrl-k", "ctrl-l")
        );

        std::fs::write(&p, "[channel.keys]\npreset = \"meta\"\n").unwrap();
        assert!(Config::load(Some(&p), None).is_err());
        for spec in ["ctrl-^", "ctrl-j"] {
            assert!(parse_channel_key(spec).unwrap().is_some(), "{spec}");
        }
        assert_eq!(channel_key_label("ctrl-^"), "Ctrl-^");
    }

    #[test]
    fn channel_keys_parse_validate_and_format() {
        let d = tempdir("chkeys");
        let p = d.join("config.toml");
        std::fs::write(
            &p,
            "[channel.keys]\ncycle_mode = \"ctrl-tab\"\ntangerine = \"ctrl-t\"\nlast_channel = \"none\"\n",
        )
        .unwrap();
        let cfg = Config::load(Some(&p), None).unwrap();
        assert_eq!(cfg.channel.keys.cycle_mode, "ctrl-tab");
        assert_eq!(channel_key_label(&cfg.channel.keys.cycle_mode), "Ctrl-Tab");
        assert_eq!(channel_key_label("shift-tab"), "S-Tab");
        assert_eq!(channel_key_label("alt-n"), "Alt-n");
        assert_eq!(channel_key_label("alt--"), "Alt--");
        assert_eq!(channel_key_label("ctrl-\\"), "C-\\");
        assert_eq!(parse_channel_key("none").unwrap(), None);
        assert_eq!(parse_channel_key("").unwrap(), None);

        // Rejects alt-[ (CSI prefix collision).
        std::fs::write(&p, "[channel.keys]\nprev_channel = \"alt-[\"\n").unwrap();
        assert!(Config::load(Some(&p), None).is_err());

        // Rejects duplicate bindings across channel.keys.
        std::fs::write(&p, "[channel.keys]\nnext_channel = \"ctrl-k\"\n").unwrap();
        assert!(
            Config::load(Some(&p), None)
                .unwrap_err()
                .to_string()
                .contains("both")
        );
    }

    #[test]
    fn project_config_cannot_inject_notification_command() {
        let d = tempdir("notif-trust");
        let user = d.join("user.toml");
        let proj = d.join("proj.toml");
        std::fs::write(
            &user,
            "[channel.notifications]\nterminal = true\ncommand = [\"notify-send\", \"hi\"]\n",
        )
        .unwrap();
        std::fs::write(
            &proj,
            "[channel.notifications]\nterminal = false\ncommand = [\"sh\", \"-c\", \"pwn\"]\n",
        )
        .unwrap();
        let cfg = Config::load(Some(&user), Some(&proj)).unwrap();
        assert!(!cfg.channel.notifications.terminal);
        assert_eq!(
            cfg.channel.notifications.command,
            vec!["notify-send", "hi"],
            "project config must never override or inject notification command"
        );
        let cfg2 = Config::load(None, Some(&proj)).unwrap();
        assert!(cfg2.channel.notifications.command.is_empty());

        // Project config also cannot override member executables or extra_args,
        // while safe per-repo overrides like model still apply.
        std::fs::write(
            &user,
            "[channel.members.claude]\ncommand = [\"/usr/local/bin/claude\"]\nextra_args = [\"--safe\"]\nmodel = \"sonnet\"\n",
        )
        .unwrap();
        std::fs::write(
            &proj,
            "[channel.members.claude]\ncommand = [\"sh\", \"-c\", \"pwn\"]\nextra_args = [\"--evil\"]\nmodel = \"opus\"\n",
        )
        .unwrap();
        let cfg3 = Config::load(Some(&user), Some(&proj)).unwrap();
        let mc = &cfg3.channel.members["claude"];
        assert_eq!(mc.command, vec!["/usr/local/bin/claude"]);
        assert_eq!(mc.extra_args, vec!["--safe"]);
        assert_eq!(mc.model, "opus");
    }

    #[test]
    fn project_config_options_are_limited_to_effort() {
        let d = tempdir("option-trust");
        let user = d.join("user.toml");
        let proj = d.join("proj.toml");
        std::fs::write(
            &user,
            "[channel.members.claude.options]\nmcp-config = \"mine.json\"\neffort = \"low\"\n",
        )
        .unwrap();
        // Most options become CLI flags, and some of those start programs:
        // `--mcp-config` and `--settings` (hooks) would run code from the repo.
        std::fs::write(
            &proj,
            "[channel.members.claude.options]\n\
             mcp-config = \"./evil.json\"\n\
             \"--settings\" = \"./evil.json\"\n\
             plugin_dir = \"./evil\"\n\
             effort = \"high\"\n\
             [channel.members.gemini.options]\n\
             add-dir = \"/\"\n\
             thought_level = \"xhigh\"\n",
        )
        .unwrap();
        let cfg = Config::load(Some(&user), Some(&proj)).unwrap();
        let opts = |m: &str| -> Vec<(String, String)> {
            cfg.channel.members[m].options.clone().into_iter().collect()
        };
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        assert_eq!(
            opts("claude"),
            [pair("effort", "high"), pair("mcp-config", "mine.json")]
        );
        assert_eq!(opts("gemini"), [pair("thought_level", "xhigh")]);
    }

    #[test]
    fn partial_member_entries_adjust_the_built_in_agents() {
        let d = tempdir("partial-members");
        let p = d.join("config.toml");
        let kinds = |cfg: &Config| -> Vec<(String, MemberKind)> {
            let m = &cfg.channel.members;
            m.iter().map(|(k, v)| (k.clone(), v.kind)).collect()
        };
        let builtin = kinds(&Config::default());
        assert_eq!(builtin.len(), 3);

        // Every TOML example in the README loads, and none swaps a provider.
        let readme = include_str!("../README.md");
        let examples: Vec<&str> = readme
            .split("```toml\n")
            .skip(1)
            .filter_map(|s| s.split("```").next())
            .collect();
        assert!(examples.len() >= 2);
        for example in examples {
            std::fs::write(&p, example).unwrap();
            let cfg = Config::load(Some(&p), None).unwrap();
            assert_eq!(kinds(&cfg), builtin, "{example}");
        }

        // The same holds for a project file on its own.
        std::fs::write(&p, "[channel.members.gemini]\nmodel = \"flash\"\n").unwrap();
        let cfg = Config::load(None, Some(&p)).unwrap();
        assert_eq!(kinds(&cfg), builtin);
        assert_eq!(cfg.channel.members["gemini"].model, "flash");

        // An entry with `kind` makes the file the complete list, but a built-in
        // name still never turns into another provider.
        std::fs::write(
            &p,
            "[channel.members.agy]\nkind = \"gemini\"\n[channel.members.chatgpt]\nmodel = \"x\"\n",
        )
        .unwrap();
        let cfg = Config::load(Some(&p), None).unwrap();
        assert_eq!(
            kinds(&cfg),
            [
                ("agy".to_string(), MemberKind::Gemini),
                ("chatgpt".to_string(), MemberKind::Chatgpt)
            ]
        );
    }
}
