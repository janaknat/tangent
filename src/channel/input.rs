//! Text input, `/` and `@` pop-ups, key handling and sending messages.

use super::*;

#[derive(Default)]
pub(super) struct TextInput {
    pub(super) text: String,
    /// Cursor position in char indices.
    pub(super) cursor: usize,
}

impl TextInput {
    pub(super) fn insert(&mut self, ch: char) {
        let byte = self.byte_index(self.cursor);
        self.text.insert(byte, ch);
        self.cursor += 1;
    }

    pub(super) fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let mut clean = String::with_capacity(s.len());
        let mut chars = s.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    clean.push('\n');
                }
                '\n' => clean.push('\n'),
                '\t' => clean.push_str("  "),
                c if !c.is_control() => clean.push(c),
                _ => {}
            }
        }
        if clean.is_empty() {
            return;
        }
        let added = clean.chars().count();
        let byte = self.byte_index(self.cursor);
        self.text.insert_str(byte, &clean);
        self.cursor += added;
    }

    pub(super) fn move_up(&mut self) -> bool {
        if !self.text.contains('\n') {
            return false;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let cur = self.cursor.min(chars.len());
        let mut line_start = cur;
        while line_start > 0 && chars[line_start - 1] != '\n' {
            line_start -= 1;
        }
        if line_start == 0 {
            return false;
        }
        let col = cur - line_start;
        let prev_end = line_start - 1;
        let mut prev_start = prev_end;
        while prev_start > 0 && chars[prev_start - 1] != '\n' {
            prev_start -= 1;
        }
        let prev_len = prev_end - prev_start;
        self.cursor = prev_start + col.min(prev_len);
        true
    }

    pub(super) fn move_down(&mut self) -> bool {
        if !self.text.contains('\n') {
            return false;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let len = chars.len();
        let cur = self.cursor.min(len);
        let mut line_start = cur;
        while line_start > 0 && chars[line_start - 1] != '\n' {
            line_start -= 1;
        }
        let mut line_end = cur;
        while line_end < len && chars[line_end] != '\n' {
            line_end += 1;
        }
        if line_end >= len {
            return false;
        }
        let col = cur - line_start;
        let next_start = line_end + 1;
        let mut next_end = next_start;
        while next_end < len && chars[next_end] != '\n' {
            next_end += 1;
        }
        let next_len = next_end - next_start;
        self.cursor = next_start + col.min(next_len);
        true
    }

    pub(super) fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let end = self.byte_index(self.cursor);
        self.cursor -= 1;
        let start = self.byte_index(self.cursor);
        self.text.replace_range(start..end, "");
    }

    pub(super) fn delete(&mut self) {
        let len = self.text.chars().count();
        if self.cursor >= len {
            return;
        }
        let start = self.byte_index(self.cursor);
        let end = self.byte_index(self.cursor + 1);
        self.text.replace_range(start..end, "");
    }

    pub(super) fn word_left_pos(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.cursor.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        if i > 0 {
            let want_word = is_word_char(chars[i - 1]);
            while i > 0 && !chars[i - 1].is_whitespace() && is_word_char(chars[i - 1]) == want_word
            {
                i -= 1;
            }
        }
        i
    }

    pub(super) fn word_right_pos(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let len = chars.len();
        let mut i = self.cursor.min(len);
        while i < len && chars[i].is_whitespace() {
            i += 1;
        }
        if i < len {
            let want_word = is_word_char(chars[i]);
            while i < len && !chars[i].is_whitespace() && is_word_char(chars[i]) == want_word {
                i += 1;
            }
        }
        i
    }

    pub(super) fn word_left(&mut self) {
        self.cursor = self.word_left_pos();
    }

    pub(super) fn word_right(&mut self) {
        self.cursor = self.word_right_pos();
    }

    pub(super) fn delete_word(&mut self) {
        let new_cursor = self.word_left_pos();
        if new_cursor < self.cursor {
            let start = self.byte_index(new_cursor);
            let end = self.byte_index(self.cursor);
            self.text.replace_range(start..end, "");
            self.cursor = new_cursor;
        }
    }

    pub(super) fn delete_word_forward(&mut self) {
        let target = self.word_right_pos();
        if target > self.cursor {
            let start = self.byte_index(self.cursor);
            let end = self.byte_index(target);
            self.text.replace_range(start..end, "");
        }
    }

    pub(super) fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub(super) fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    pub(super) fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub(super) fn right(&mut self) {
        let len = self.text.chars().count();
        self.cursor = (self.cursor + 1).min(len);
    }

    pub(super) fn home(&mut self) {
        if !self.text.contains('\n') {
            self.cursor = 0;
            return;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.cursor.min(chars.len());
        while i > 0 && chars[i - 1] != '\n' {
            i -= 1;
        }
        self.cursor = i;
    }

    pub(super) fn end(&mut self) {
        let chars: Vec<char> = self.text.chars().collect();
        let len = chars.len();
        if !self.text.contains('\n') {
            self.cursor = len;
            return;
        }
        let mut i = self.cursor.min(len);
        while i < len && chars[i] != '\n' {
            i += 1;
        }
        self.cursor = i;
    }

    pub(super) fn byte_index(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(self.text.len())
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub(super) fn is_handle_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// An in-progress `@mention` ending at the cursor: the char index of the `@`
/// and the lowercased partial handle typed after it. Mirrors the boundary rule
/// in `ChannelState::resolve_mentions`, so `me@host` is not a mention.
pub(super) fn mention_query(input: &TextInput) -> Option<(usize, String)> {
    let chars: Vec<char> = input.text.chars().collect();
    let cur = input.cursor.min(chars.len());
    let mut start = cur;
    while start > 0 && is_handle_char(chars[start - 1]) {
        start -= 1;
    }
    if start == 0 || chars[start - 1] != '@' {
        return None;
    }
    let at = start - 1;
    if at > 0 && chars[at - 1].is_ascii_alphanumeric() {
        return None;
    }
    let query: String = chars[start..cur].iter().collect();
    Some((at, query.to_ascii_lowercase()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MentionOption {
    pub(super) handle: String,
    pub(super) desc: String,
    pub(super) color: Color,
}

/// Active members and `@all` matching `query`.
pub(super) fn mention_options(state: &ChannelState, query: &str) -> Vec<MentionOption> {
    state
        .mention_candidates(query)
        .into_iter()
        .map(|(tok, desc)| {
            let handle = tok.trim_start_matches('@').to_string();
            let color = match handle.as_str() {
                "all" => Color::Green,
                h if state.members.contains_key(h) => member_color(state, h),
                _ => Color::Cyan,
            };
            MentionOption {
                handle,
                desc,
                color,
            }
        })
        .collect()
}

pub(super) struct SlashOption {
    pub(super) name: &'static str,
    pub(super) desc: &'static str,
    pub(super) takes_args: bool,
}

pub(super) const SLASH_COMMANDS: &[SlashOption] = &[
    SlashOption {
        name: "new",
        desc: "open a new channel [name] [--worktree | <dir>]",
        takes_args: true,
    },
    SlashOption {
        name: "channels",
        desc: "open fuzzy channel switcher (C-\\ k)",
        takes_args: false,
    },
    SlashOption {
        name: "sidebar",
        desc: "toggle channels & threads sidebar (C-\\ b)",
        takes_args: false,
    },
    SlashOption {
        name: "rename",
        desc: "rename active or named channel [target] <new-name>",
        takes_args: true,
    },
    SlashOption {
        name: "done",
        desc: "archive active channel",
        takes_args: false,
    },
    SlashOption {
        name: "dnd",
        desc: "toggle Do Not Disturb for Tangerine HUD",
        takes_args: false,
    },
    SlashOption {
        name: "detach",
        desc: "detach terminal while agents keep running in background",
        takes_args: false,
    },
    SlashOption {
        name: "copy",
        desc: "copy latest reply, #id, or last code block to clipboard (OSC 52)",
        takes_args: true,
    },
    SlashOption {
        name: "doctor",
        desc: "check installed CLIs, versions, and environment health",
        takes_args: false,
    },
    SlashOption {
        name: "review",
        desc: "have read-only agents review current diff & writer consolidate [focus]",
        takes_args: true,
    },
    SlashOption {
        name: "diff",
        desc: "post git status & diff summary [base]",
        takes_args: true,
    },
    SlashOption {
        name: "assign",
        desc: "assign per-agent tasks in parallel (<member>: <task>; ...)",
        takes_args: true,
    },
    SlashOption {
        name: "pin",
        desc: "pin a channel decision or message ([#id | decision text])",
        takes_args: true,
    },
    SlashOption {
        name: "pins",
        desc: "list pinned channel decisions",
        takes_args: false,
    },
    SlashOption {
        name: "unpin",
        desc: "remove a pinned decision <id>",
        takes_args: true,
    },
    SlashOption {
        name: "add",
        desc: "add extra agent instance [--fresh] <claude|gemini|chatgpt> or <name> [provider] [--model M]",
        takes_args: true,
    },
    SlashOption {
        name: "remove",
        desc: "remove an added agent from this channel <name>",
        takes_args: true,
    },
    SlashOption {
        name: "steer",
        desc: "send immediately mid-turn",
        takes_args: true,
    },
    SlashOption {
        name: "stop",
        desc: "stop one running agent or all [member|all]",
        takes_args: true,
    },
    SlashOption {
        name: "writer",
        desc: "hand single-writer edit baton to one agent",
        takes_args: true,
    },
    SlashOption {
        name: "default",
        desc: "set default target <name|last|all>",
        takes_args: true,
    },
    SlashOption {
        name: "view",
        desc: "split Agent View by agent ([agent1 agent2 | off])",
        takes_args: true,
    },
    SlashOption {
        name: "hops",
        desc: "set agent-to-agent auto-handoff limit [N|default]",
        takes_args: true,
    },
    SlashOption {
        name: "permissions",
        desc: "set tool approval mode <accept-edits|auto|yolo|yolo-all (not in threads)>",
        takes_args: true,
    },
    SlashOption {
        name: "model",
        desc: "switch agent model <member> <model|default>",
        takes_args: true,
    },
    SlashOption {
        name: "opt",
        desc: "list or set agent-native options <member> [filter | key value|default]",
        takes_args: true,
    },
    SlashOption {
        name: "effort",
        desc: "open 1-modal effort picker for all agents (or /effort <member> <level>)",
        takes_args: false,
    },
    SlashOption {
        name: "usage",
        desc: "view remaining subscription quotas across all agents [refresh]",
        takes_args: false,
    },
    SlashOption {
        name: "trace",
        desc: "toggle full thinking & tool trace [on|off]",
        takes_args: false,
    },
    SlashOption {
        name: "threads",
        desc: "open searchable threads switcher, or thread #N directly [N]",
        takes_args: false,
    },
    SlashOption {
        name: "post",
        desc: "post open thread's latest answer to main",
        takes_args: false,
    },
    SlashOption {
        name: "open",
        desc: "pop into native agy/claude TUI <member>",
        takes_args: true,
    },
    SlashOption {
        name: "exit",
        desc: "close thread (in thread) or close active channel",
        takes_args: false,
    },
    SlashOption {
        name: "help",
        desc: "show keyboard & command reference",
        takes_args: false,
    },
    SlashOption {
        name: "quit",
        desc: "save all channels and quit tangent (Ctrl-Q)",
        takes_args: false,
    },
    SlashOption {
        name: "/",
        desc: "send native CLI slash command to agent (//cmd or @agent //cmd)",
        takes_args: false,
    },
];

/// Converts a `//cmd ...` or `@agent //cmd ...` passthrough input into the
/// single-slash message (`/cmd ...` or `@agent /cmd ...`) sent to the agent.
pub(super) fn unwrap_native_slash(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let mut rest = trimmed;
    let mut prefix_len = 0usize;
    while rest.starts_with('@') {
        let after_at = &rest[1..];
        let end = after_at
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(after_at.len());
        if end == 0 {
            break;
        }
        let next = after_at[end..].trim_start();
        prefix_len = trimmed.len() - next.len();
        rest = next;
    }
    let cmd = rest.strip_prefix("//")?;
    if cmd.is_empty() || cmd.starts_with(char::is_whitespace) {
        return None;
    }
    Some(format!("{}/{cmd}", &trimmed[..prefix_len]))
}

/// Returns the partial command name when typing `/cmd` at the start of an input
/// box (before any space), so typing `/` pops the command autocomplete list.
pub(super) fn slash_query(input: &TextInput) -> Option<String> {
    let trimmed = input.text.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    if rest.starts_with('/') || rest.contains(char::is_whitespace) {
        return None;
    }
    let leading = input.text.len() - trimmed.len();
    let start_chars = input.text[..leading].chars().count();
    if input.cursor <= start_chars {
        return None;
    }
    Some(rest.to_ascii_lowercase())
}

pub(super) fn slash_options(query: &str) -> Vec<&'static SlashOption> {
    SLASH_COMMANDS
        .iter()
        .filter(|o| query.is_empty() || o.name.starts_with(query) || o.name.contains(query))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SlashItem {
    pub(super) label: String,
    pub(super) insert: String,
    pub(super) desc: String,
    pub(super) color: Color,
    /// Append a trailing space when inserted so the next argument's popup opens
    /// right away (or the user can type optional trailing arguments).
    pub(super) add_space: bool,
    /// Member whose CLI options should be discovered in the background when
    /// this item is accepted (e.g. picking `<member>` for `/model` or `/opt`).
    pub(super) probe_member: Option<String>,
}

pub(super) struct SlashPopup {
    pub(super) focus: Focus,
    pub(super) title: String,
    pub(super) query: String,
    pub(super) items: Vec<SlashItem>,
}

/// Parses an in-progress `/cmd arg1 arg2…` at the cursor once at least one
/// whitespace separator follows `/cmd`. Returns `None` when the cursor isn't
/// at the end of the line (editing mid-line shouldn't pop completions).
struct SlashArgQuery<'a> {
    cmd: String,
    done: Vec<&'a str>,
    partial: &'a str,
}

fn slash_arg_query(input: &TextInput) -> Option<SlashArgQuery<'_>> {
    let cur_b = input.byte_index(input.cursor);
    if !input.text[cur_b..].trim().is_empty() {
        return None;
    }
    let before = input.text[..cur_b].trim_start();
    let rest = before.strip_prefix('/')?;
    let ws = rest.find(char::is_whitespace)?;
    let cmd = rest[..ws].to_ascii_lowercase();
    if cmd.is_empty() {
        return None;
    }
    let after_cmd = &rest[ws..];
    let trailing_ws = after_cmd.chars().last().is_some_and(char::is_whitespace);
    let mut tokens: Vec<&str> = after_cmd.split_whitespace().collect();
    let partial = if trailing_ws {
        ""
    } else {
        tokens.pop().unwrap_or("")
    };
    Some(SlashArgQuery {
        cmd,
        done: tokens,
        partial,
    })
}

fn filter_items(items: Vec<SlashItem>, partial: &str) -> Vec<SlashItem> {
    let q = partial.trim().trim_start_matches('@').to_ascii_lowercase();
    if q.is_empty() {
        return items;
    }
    let mut starts = Vec::new();
    let mut contains = Vec::new();
    for item in items {
        let lbl = item.label.to_ascii_lowercase();
        let bare = lbl.trim_start_matches('/');
        let desc = item.desc.to_ascii_lowercase();
        if bare.starts_with(&q) || lbl.starts_with(&q) {
            starts.push(item);
        } else if bare.contains(&q) || desc.contains(&q) {
            contains.push(item);
        }
    }
    starts.extend(contains);
    starts
}

/// An in-progress `//cmd` or `@agent //cmd` native slash command query at the
/// end of the input box (before any arguments after `//cmd`).
struct NativeSlashQuery {
    prefix: String,
    query: String,
}

fn native_slash_query(input: &TextInput) -> Option<NativeSlashQuery> {
    let cur_b = input.byte_index(input.cursor);
    if !input.text[cur_b..].trim().is_empty() {
        return None;
    }
    let before = input.text[..cur_b].trim_start();
    let mut rest = before;
    let mut prefix_len = 0usize;
    while rest.starts_with('@') {
        let after_at = &rest[1..];
        let end = after_at
            .find(|c: char| !is_handle_char(c))
            .unwrap_or(after_at.len());
        if end == 0 {
            break;
        }
        let after_handle = &after_at[end..];
        if !after_handle.starts_with(char::is_whitespace) {
            break;
        }
        let next = after_handle.trim_start();
        prefix_len = before.len() - next.len();
        rest = next;
    }
    let after_slashes = rest.strip_prefix("//")?;
    if after_slashes.contains(char::is_whitespace) {
        return None;
    }
    Some(NativeSlashQuery {
        prefix: before[..prefix_len].to_string(),
        query: after_slashes.to_ascii_lowercase(),
    })
}

fn format_native_cmd_desc(cmd: &options::NativeCommand) -> String {
    match (cmd.arg_hint.is_empty(), cmd.description.is_empty()) {
        (false, false) => format!("{} — {}", cmd.arg_hint, cmd.description),
        (false, true) => cmd.arg_hint.clone(),
        (true, false) => cmd.description.clone(),
        (true, true) => String::new(),
    }
}

fn native_slash_popup(
    state: &ChannelState,
    probing: &HashSet<String>,
    focus: Focus,
    q: NativeSlashQuery,
) -> Option<SlashPopup> {
    let targets = state.resolve_user_targets(&q.prefix);
    if targets.is_empty() {
        return None;
    }
    let single = targets.len() == 1;
    let target_label = targets
        .iter()
        .map(|t| format!("@{t}"))
        .collect::<Vec<_>>()
        .join(" + ");
    let mut entries: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut idx_by_name: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut any_probing = false;
    for name in &targets {
        let Some(m) = state.members.get(name) else {
            continue;
        };
        if let Some(cmds) = options::cached_native_commands(m.kind, &m.command) {
            for cmd in cmds {
                let key = cmd.name.to_ascii_lowercase();
                let desc = format_native_cmd_desc(&cmd);
                if let Some(&pos) = idx_by_name.get(&key) {
                    if entries[pos].1.is_empty() && !desc.is_empty() {
                        entries[pos].1 = desc;
                    }
                    if !entries[pos].2.contains(name) {
                        entries[pos].2.push(name.clone());
                    }
                } else {
                    idx_by_name.insert(key, entries.len());
                    entries.push((cmd.name, desc, vec![name.clone()]));
                }
            }
        } else if probing.contains(name) {
            any_probing = true;
        }
    }
    if entries.is_empty() {
        if any_probing {
            return Some(SlashPopup {
                focus,
                title: format!(" // {target_label} commands "),
                query: q.query,
                items: vec![SlashItem {
                    label: "loading…".into(),
                    insert: String::new(),
                    desc: format!("discovering {target_label} native commands…"),
                    color: Color::DarkGray,
                    add_space: false,
                    probe_member: None,
                }],
            });
        }
        return None;
    }
    let raw: Vec<SlashItem> = entries
        .into_iter()
        .map(|(name, desc, owners)| {
            let color = if owners.len() == 1 {
                member_color(state, &owners[0])
            } else {
                Color::Yellow
            };
            let desc = if single || owners.len() == targets.len() {
                desc
            } else {
                let tag = owners
                    .iter()
                    .map(|o| format!("@{o}"))
                    .collect::<Vec<_>>()
                    .join(",");
                if desc.is_empty() {
                    format!("[{tag}]")
                } else {
                    format!("[{tag}] {desc}")
                }
            };
            SlashItem {
                label: format!("//{name}"),
                insert: format!("{}//{name}", q.prefix),
                desc,
                color,
                add_space: true,
                probe_member: None,
            }
        })
        .collect();
    let items = filter_items(raw, &q.query);
    (!items.is_empty()).then_some(SlashPopup {
        focus,
        title: format!(" // {target_label} commands (↑↓ · Tab/Enter · Esc) "),
        query: q.query,
        items,
    })
}

fn member_items(
    state: &ChannelState,
    prefix: &str,
    add_space: bool,
    probe: bool,
    desc_fn: impl Fn(&MemberState) -> String,
) -> Vec<SlashItem> {
    state
        .active_members()
        .into_iter()
        .map(|m| SlashItem {
            label: m.name.clone(),
            insert: format!("{prefix} {}", m.name),
            desc: desc_fn(m),
            color: member_color(state, &m.name),
            add_space,
            probe_member: probe.then(|| m.name.clone()),
        })
        .collect()
}

fn member_role_desc(state: &ChannelState, m: &MemberState) -> String {
    let provider = match m.kind {
        MemberKind::Claude => "claude",
        MemberKind::Gemini => "gemini",
        MemberKind::Chatgpt => "chatgpt",
    };
    let role = if state.can_write(&m.name) {
        "current writer ✎"
    } else {
        "read-only"
    };
    if m.model.is_empty() {
        format!("{provider} · {role}")
    } else {
        format!("{provider} ({}) · {role}", m.model)
    }
}

fn slash_arg_popup(
    state: &ChannelState,
    running: &BTreeMap<String, RunningTurn>,
    focus: Focus,
    q: SlashArgQuery<'_>,
) -> Option<SlashPopup> {
    let cmd = q.cmd.as_str();
    let prefix = format!("/{cmd}");
    let (title, raw): (String, Vec<SlashItem>) = match (cmd, q.done.as_slice()) {
        ("writer" | "baton", []) => (
            " /writer — hand write baton to ".into(),
            member_items(state, &prefix, false, false, |m| member_role_desc(state, m)),
        ),
        ("default", []) => {
            let mut items = member_items(state, &prefix, false, false, |m| {
                let mut d = member_role_desc(state, m);
                if matches!(&state.default_target, state::DefaultTarget::Member(n) if n == &m.name)
                {
                    d.push_str(" (current)");
                }
                d
            });
            let last_cur = matches!(state.default_target, state::DefaultTarget::Last);
            let all_cur = matches!(state.default_target, state::DefaultTarget::All);
            items.push(SlashItem {
                label: "last".into(),
                insert: format!("{prefix} last"),
                desc: if last_cur {
                    "last @mentioned member (current)".into()
                } else {
                    "last @mentioned member".into()
                },
                color: Color::Cyan,
                add_space: false,
                probe_member: None,
            });
            items.push(SlashItem {
                label: "all".into(),
                insert: format!("{prefix} all"),
                desc: if all_cur {
                    "every active agent (current)".into()
                } else {
                    "every active agent".into()
                },
                color: Color::Green,
                add_space: false,
                probe_member: None,
            });
            (" /default — unmentioned messages go to ".into(), items)
        }
        ("permissions" | "perm", []) => {
            let cur = state.permission_policy;
            let mk =
                |name: &str, desc: &str, pol: state::PermissionPolicy, color: Color| SlashItem {
                    label: name.into(),
                    insert: format!("{prefix} {name}"),
                    desc: if cur == pol {
                        format!("{desc} (current)")
                    } else {
                        desc.into()
                    },
                    color,
                    add_space: false,
                    probe_member: None,
                };
            (
                " /permissions — writer approval mode ".into(),
                vec![
                    mk(
                        "accept-edits",
                        "edits auto-approved, commands prompt",
                        state::PermissionPolicy::AcceptEdits,
                        Color::Gray,
                    ),
                    mk(
                        "auto",
                        "safe commands auto-approved",
                        state::PermissionPolicy::Auto,
                        Color::Green,
                    ),
                    mk(
                        "yolo",
                        "all writer tool permissions auto-approved",
                        state::PermissionPolicy::Yolo,
                        Color::Red,
                    ),
                    mk(
                        "yolo-all",
                        "auto-approve non-edit tools for writer & read-only seats",
                        state::PermissionPolicy::YoloAll,
                        Color::LightRed,
                    ),
                    SlashItem {
                        label: "reset".into(),
                        insert: format!("{prefix} reset"),
                        desc: "forget every `[a] Always` choice in this channel".into(),
                        color: Color::Gray,
                        add_space: false,
                        probe_member: None,
                    },
                ],
            )
        }
        ("remove" | "rm" | "kick", []) => (
            " /remove — remove agent from channel ".into(),
            member_items(state, &prefix, false, false, |m| member_role_desc(state, m)),
        ),
        ("stop", []) => {
            let mut items: Vec<SlashItem> = if running.is_empty() {
                member_items(state, &prefix, false, false, |m| member_role_desc(state, m))
            } else {
                running
                    .keys()
                    .map(|name| SlashItem {
                        label: name.clone(),
                        insert: format!("{prefix} {name}"),
                        desc: "running now".into(),
                        color: member_color(state, name),
                        add_space: false,
                        probe_member: None,
                    })
                    .collect()
            };
            items.push(SlashItem {
                label: "all".into(),
                insert: format!("{prefix} all"),
                desc: "stop every running agent".into(),
                color: Color::Red,
                add_space: false,
                probe_member: None,
            });
            (" /stop — stop running agent ".into(), items)
        }
        ("open", []) => (
            " /open — attach to native CLI TUI ".into(),
            member_items(state, &prefix, false, false, |m| {
                if running.contains_key(&m.name) {
                    "running — stop before /open".into()
                } else {
                    member_role_desc(state, m)
                }
            }),
        ),
        ("add", []) => (
            " /add — spawn another agent seat ".into(),
            vec![
                SlashItem {
                    label: "claude".into(),
                    insert: format!("{prefix} claude"),
                    desc: "add Claude Code seat (auto-named)".into(),
                    color: Color::Indexed(215),
                    add_space: true,
                    probe_member: None,
                },
                SlashItem {
                    label: "gemini".into(),
                    insert: format!("{prefix} gemini"),
                    desc: "add Gemini seat (auto-named)".into(),
                    color: Color::Indexed(141),
                    add_space: true,
                    probe_member: None,
                },
                SlashItem {
                    label: "chatgpt".into(),
                    insert: format!("{prefix} chatgpt"),
                    desc: "add ChatGPT/Codex seat (auto-named)".into(),
                    color: Color::Indexed(114),
                    add_space: true,
                    probe_member: None,
                },
            ],
        ),
        ("model", []) => (
            " /model — pick agent ".into(),
            member_items(state, &prefix, true, true, |m| {
                let cur = if m.model.is_empty() {
                    "default"
                } else {
                    m.model.as_str()
                };
                format!("current: {cur}")
            }),
        ),
        ("model", [who]) => {
            let who = who.trim_start_matches('@');
            let m = state.members.get(who)?;
            let mut items = vec![SlashItem {
                label: "default".into(),
                insert: format!("{prefix} {who} default"),
                desc: if m.model.is_empty() {
                    "CLI default (current)".into()
                } else {
                    "reset to CLI default".into()
                },
                color: Color::Cyan,
                add_space: false,
                probe_member: None,
            }];
            let mut seen = vec!["default".to_string()];
            if m.kind == MemberKind::Gemini {
                if let Some(specs) = options::cached_session(&m.command)
                    && let Some(mspec) = specs.iter().find(|s| s.key == "model")
                {
                    for choice in &mspec.choices {
                        seen.push(choice.clone());
                        let mut desc = String::new();
                        if m.model == *choice {
                            desc.push_str("current");
                        } else if mspec.current.as_deref() == Some(choice.as_str()) {
                            desc.push_str("agent default");
                        }
                        items.push(SlashItem {
                            label: choice.clone(),
                            insert: format!("{prefix} {who} {choice}"),
                            desc,
                            color: member_color(state, who),
                            add_space: false,
                            probe_member: None,
                        });
                    }
                }
            } else if let Some(models) = options::cached_models(m.kind, &m.command)
                && !models.is_empty()
            {
                if let Some(def) = models.iter().find(|ms| ms.is_default) {
                    let def_id = if def.resolved.is_empty() {
                        def.value.as_str()
                    } else {
                        def.resolved.as_str()
                    };
                    items[0].desc = if m.model.is_empty() {
                        format!("CLI default: {def_id} (current)")
                    } else {
                        format!("reset to CLI default ({def_id})")
                    };
                }
                for ms in models {
                    seen.push(ms.value.clone());
                    let mut parts: Vec<String> = Vec::new();
                    if !ms.resolved.is_empty() {
                        parts.push(ms.resolved.clone());
                    } else if !ms.display_name.is_empty() {
                        parts.push(ms.display_name.clone());
                    }
                    if !ms.description.is_empty() {
                        parts.push(ms.description.clone());
                    }
                    let mut desc = parts.join(" · ");
                    if m.model == ms.value {
                        if desc.is_empty() {
                            desc.push_str("current");
                        } else {
                            desc.push_str(" (current)");
                        }
                    } else if ms.is_default {
                        if desc.is_empty() {
                            desc.push_str("CLI default");
                        } else {
                            desc.push_str(" (CLI default)");
                        }
                    }
                    items.push(SlashItem {
                        label: ms.value.clone(),
                        insert: format!("{prefix} {who} {}", ms.value),
                        desc,
                        color: member_color(state, who),
                        add_space: false,
                        probe_member: None,
                    });
                }
            } else if m.kind == MemberKind::Claude {
                for (alias, about) in [
                    ("opus", "most capable Claude model"),
                    ("sonnet", "balanced Claude model"),
                    ("haiku", "fastest Claude model"),
                ] {
                    seen.push(alias.to_string());
                    let desc = if m.model == alias {
                        format!("{about} (current)")
                    } else {
                        about.into()
                    };
                    items.push(SlashItem {
                        label: alias.into(),
                        insert: format!("{prefix} {who} {alias}"),
                        desc,
                        color: member_color(state, who),
                        add_space: false,
                        probe_member: None,
                    });
                }
            }
            if !m.model.is_empty() && !seen.contains(&m.model) {
                items.push(SlashItem {
                    label: m.model.clone(),
                    insert: format!("{prefix} {who} {}", m.model),
                    desc: "current".into(),
                    color: member_color(state, who),
                    add_space: false,
                    probe_member: None,
                });
            }
            (format!(" /model @{who} — pick model "), items)
        }
        ("hops", []) => {
            let cur = state.max_auto_hops;
            let presets: &[(u8, &str)] = &[
                (0, "always ask before agent→agent handoff"),
                (2, "2 auto-handoffs"),
                (5, "5 auto-handoffs"),
                (10, "10 auto-handoffs"),
                (20, "20 auto-handoffs"),
            ];
            let mut items = Vec::new();
            if let Ok(typed) = q.partial.parse::<u8>()
                && !presets.iter().any(|(n, _)| *n == typed)
            {
                let mut desc = if typed == 1 {
                    "1 auto-handoff".to_string()
                } else {
                    format!("{typed} auto-handoffs")
                };
                if typed == cur {
                    desc.push_str(" (current)");
                }
                items.push(SlashItem {
                    label: typed.to_string(),
                    insert: format!("{prefix} {typed}"),
                    desc,
                    color: Color::Cyan,
                    add_space: false,
                    probe_member: None,
                });
            }
            for &(n, base_desc) in presets {
                let desc = if n == cur {
                    format!("{base_desc} (current)")
                } else {
                    base_desc.to_string()
                };
                items.push(SlashItem {
                    label: n.to_string(),
                    insert: format!("{prefix} {n}"),
                    desc,
                    color: if n == 0 { Color::Yellow } else { Color::Cyan },
                    add_space: false,
                    probe_member: None,
                });
            }
            items.push(SlashItem {
                label: "default".into(),
                insert: format!("{prefix} default"),
                desc: "reset to config default".into(),
                color: Color::Gray,
                add_space: false,
                probe_member: None,
            });
            (
                format!(" /hops — agent→agent limit (current: {cur}) "),
                items,
            )
        }
        ("effort", []) => (
            " /effort — pick agent (or Enter /effort for picker) ".into(),
            member_items(state, &prefix, true, true, |m| {
                let cur = options::effort_value(m.kind, &m.options).unwrap_or("default");
                format!("current: {cur}")
            }),
        ),
        ("effort", [who]) => {
            let who = who.trim_start_matches('@');
            let m = state.members.get(who)?;
            let cur = options::effort_value(m.kind, &m.options);
            let mut items = Vec::new();
            if let Some(info) = options::effort_info(m.kind, &m.command, &m.model) {
                for lvl in info.levels {
                    let is_def = info.default.as_deref() == Some(lvl.as_str());
                    let is_cur = cur == Some(lvl.as_str());
                    let desc = match (is_cur, is_def) {
                        (true, true) => "current · CLI default".into(),
                        (true, false) => "current".into(),
                        (false, true) => "CLI default".into(),
                        (false, false) => String::new(),
                    };
                    items.push(SlashItem {
                        label: lvl.clone(),
                        insert: format!("{prefix} {who} {lvl}"),
                        desc,
                        color: member_color(state, who),
                        add_space: false,
                        probe_member: None,
                    });
                }
            }
            items.push(SlashItem {
                label: "default".into(),
                insert: format!("{prefix} {who} default"),
                desc: if cur.is_none() {
                    "CLI default (current)".into()
                } else {
                    "reset to CLI default".into()
                },
                color: Color::Cyan,
                add_space: false,
                probe_member: None,
            });
            (format!(" /effort @{who} — pick level "), items)
        }
        ("opt" | "opts" | "options", []) => (
            " /opt — pick agent ".into(),
            member_items(state, &prefix, true, true, |m| {
                if m.options.is_empty() {
                    "defaults".into()
                } else {
                    let set: Vec<String> =
                        m.options.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    set.join(" ")
                }
            }),
        ),
        ("opt" | "opts" | "options", [who]) => {
            let who = who.trim_start_matches('@');
            let m = state.members.get(who)?;
            let (flags, session) = options::cached_specs(m.kind, &m.command);
            let session = session.unwrap_or_default();
            let mut items = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for s in session.iter().chain(flags.iter()) {
                if s.key == "mode" || options::reserved(m.kind, &s.key).is_some() {
                    continue;
                }
                if !seen.insert(s.key.clone()) {
                    continue;
                }
                let mut desc = if !s.label.is_empty() {
                    s.label.clone()
                } else {
                    s.description.clone()
                };
                if let Some(cur) = m.options.get(&s.key) {
                    desc = format!("= {cur} · {desc}");
                } else if let Some(ref cur) = s.current {
                    desc = format!("= {cur} (default) · {desc}");
                }
                items.push(SlashItem {
                    label: s.key.clone(),
                    insert: format!("{prefix} {who} {}", s.key),
                    desc,
                    color: Color::Cyan,
                    add_space: true,
                    probe_member: None,
                });
            }
            if items.is_empty() {
                return None;
            }
            (format!(" /opt @{who} — pick option "), items)
        }
        ("opt" | "opts" | "options", [who, key]) => {
            let who = who.trim_start_matches('@');
            let m = state.members.get(who)?;
            let norm = options::normalize_key(key);
            let (flags, session) = options::cached_specs(m.kind, &m.command);
            let session = session.unwrap_or_default();
            let spec = session
                .iter()
                .chain(flags.iter())
                .find(|s| s.key.replace('_', "-") == norm.replace('_', "-"));
            let cur = m.options.get(&norm).map(String::as_str);
            let mut items = Vec::new();
            if let Some(s) = spec {
                if !s.choices.is_empty() {
                    for choice in &s.choices {
                        let desc = if cur == Some(choice.as_str()) {
                            "current".into()
                        } else if s.current.as_deref() == Some(choice.as_str()) {
                            "agent default".into()
                        } else {
                            String::new()
                        };
                        items.push(SlashItem {
                            label: choice.clone(),
                            insert: format!("{prefix} {who} {norm} {choice}"),
                            desc,
                            color: member_color(state, who),
                            add_space: false,
                            probe_member: None,
                        });
                    }
                } else if s.arg.is_empty() {
                    for (val, about) in [("true", "enable flag"), ("false", "disable flag")] {
                        items.push(SlashItem {
                            label: val.into(),
                            insert: format!("{prefix} {who} {norm} {val}"),
                            desc: about.into(),
                            color: Color::Cyan,
                            add_space: false,
                            probe_member: None,
                        });
                    }
                }
            }
            if !items.is_empty() || cur.is_some() {
                items.push(SlashItem {
                    label: "default".into(),
                    insert: format!("{prefix} {who} {norm} default"),
                    desc: "clear override".into(),
                    color: Color::Cyan,
                    add_space: false,
                    probe_member: None,
                });
            }
            if items.is_empty() {
                return None;
            }
            (format!(" /opt @{who} {norm} — pick value "), items)
        }
        ("trace" | "thinking", []) => (
            " /trace — thinking & tool details ".into(),
            vec![
                SlashItem {
                    label: "on".into(),
                    insert: format!("{prefix} on"),
                    desc: "expand full thinking & tool trace".into(),
                    color: Color::Cyan,
                    add_space: false,
                    probe_member: None,
                },
                SlashItem {
                    label: "off".into(),
                    insert: format!("{prefix} off"),
                    desc: "collapse trace to compact summary".into(),
                    color: Color::Cyan,
                    add_space: false,
                    probe_member: None,
                },
            ],
        ),
        ("unpin", []) => {
            let items: Vec<SlashItem> = state
                .pins
                .iter()
                .map(|p| SlashItem {
                    label: format!("#{}", p.id),
                    insert: format!("{prefix} {}", p.id),
                    desc: crate::util::quote(&p.text, 48),
                    color: Color::Yellow,
                    add_space: false,
                    probe_member: None,
                })
                .collect();
            if items.is_empty() {
                return None;
            }
            (" /unpin — remove pinned decision ".into(), items)
        }
        ("threads", []) => {
            let items: Vec<SlashItem> = state
                .threaded_roots()
                .into_iter()
                .map(|(root, replies, _, q)| SlashItem {
                    label: format!("#{root}"),
                    insert: format!("{prefix} {root}"),
                    desc: format!(
                        "{q} · {replies} repl{}",
                        if replies == 1 { "y" } else { "ies" }
                    ),
                    color: Color::Cyan,
                    add_space: false,
                    probe_member: None,
                })
                .collect();
            if items.is_empty() {
                return None;
            }
            (" /threads — open side thread ".into(), items)
        }
        _ => return None,
    };

    let items = filter_items(raw, q.partial);
    (!items.is_empty()).then_some(SlashPopup {
        focus,
        title,
        query: q.partial.trim_start_matches('@').to_ascii_lowercase(),
        items,
    })
}

pub(super) struct MentionPopup {
    pub(super) focus: Focus,
    pub(super) at: usize,
    pub(super) options: Vec<MentionOption>,
}

/// Wraps an editable input box across visual rows of display width `width`,
/// returning `(rows, cursor_row, cursor_col)` where row 0 starts after
/// `prompt_w` columns and continuation rows are indented by 2 columns.
pub(super) fn wrap_input_lines(
    prompt_w: usize,
    text: &str,
    cursor_chars: usize,
    width: usize,
) -> (Vec<String>, usize, usize) {
    let w = width.max(4);
    let cont_indent = 2usize.min(w.saturating_sub(1));
    let mut rows: Vec<String> = vec![String::new()];
    let mut col = prompt_w.min(w.saturating_sub(1));
    let mut cur_pos: Option<(usize, usize)> = None;

    for (idx, ch) in text.chars().enumerate() {
        if ch == '\n' {
            if idx == cursor_chars {
                cur_pos = Some((rows.len() - 1, col));
            }
            rows.push(String::new());
            col = cont_indent;
            continue;
        }
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if col + cw > w && !rows.last().unwrap().is_empty() {
            rows.push(String::new());
            col = cont_indent;
        }
        if idx == cursor_chars {
            cur_pos = Some((rows.len() - 1, col));
        }
        rows.last_mut().unwrap().push(ch);
        col += cw;
    }
    let (cur_row, cur_col) = match cur_pos {
        Some(p) => p,
        None => {
            if col >= w {
                rows.push(String::new());
                (rows.len() - 1, cont_indent)
            } else {
                (rows.len() - 1, col)
            }
        }
    };
    (rows, cur_row, cur_col)
}

impl ChannelApp {
    pub(super) fn slash_popup(&self) -> Option<SlashPopup> {
        if self.help
            || self.effort.open
            || self.switcher.open
            || self.thread_switcher.open
            || !self.perm_queue.is_empty()
            || !self.question_queue.is_empty()
            || matches!(self.focus, Focus::Dispatch)
            || (self.focus == Focus::Thread && self.open_thread.is_none())
        {
            return None;
        }
        let input = match self.focus {
            Focus::Main => &self.main_input,
            Focus::Thread => &self.thread_input,
            Focus::Dispatch => return None,
        };
        if self.slash_dismissed.as_deref() == Some(input.text.as_str()) {
            return None;
        }
        let popup = if let Some(query) = slash_query(input) {
            let items: Vec<SlashItem> = slash_options(&query)
                .into_iter()
                .map(|o| {
                    let is_passthrough = o.name == "/";
                    SlashItem {
                        label: format!("/{}", o.name),
                        insert: format!("/{}", o.name),
                        desc: o.desc.to_string(),
                        color: if is_passthrough {
                            Color::Yellow
                        } else {
                            Color::Cyan
                        },
                        add_space: o.takes_args,
                        probe_member: None,
                    }
                })
                .collect();
            (!items.is_empty()).then_some(SlashPopup {
                focus: self.focus,
                title: " / commands (↑↓ · Tab/Enter · Esc) ".into(),
                query,
                items,
            })
        } else if let Some(nq) = native_slash_query(input) {
            native_slash_popup(&self.state, &self.native_cmd_probing, self.focus, nq)
        } else {
            let arg_q = slash_arg_query(input)?;
            slash_arg_popup(&self.state, &self.running, self.focus, arg_q)
        };
        // Once the user has already typed a matching command/argument in full
        // and no other option's label shares that prefix (extra entries are
        // only description substring hits, e.g. `auto-approved` for `auto`),
        // hide the popup so Enter visibly sends rather than looking like a
        // popup selection.
        popup.filter(|p| {
            let typed = input.text.trim_end();
            let exact_match = p.items.first().is_some_and(|first| {
                !first.insert.is_empty() && typed.eq_ignore_ascii_case(&first.insert)
            });
            let other_label_prefix = !p.query.is_empty()
                && p.items.iter().skip(1).any(|other| {
                    let bare = other
                        .label
                        .trim_start_matches('/')
                        .trim_start_matches('@')
                        .to_ascii_lowercase();
                    bare.starts_with(&p.query)
                });
            !(exact_match && !other_label_prefix)
        })
    }

    pub(super) fn maybe_discover_native_commands(&mut self) {
        let input = match self.focus {
            Focus::Main => &self.main_input,
            Focus::Thread => &self.thread_input,
            Focus::Dispatch => return,
        };
        if let Some(nq) = native_slash_query(input) {
            let targets = self.state.resolve_user_targets(&nq.prefix);
            for member in targets {
                self.discover_native_commands(&member);
            }
            return;
        }
        if let Some(arg_q) = slash_arg_query(input)
            && arg_q.cmd == "model"
            && let [who] = arg_q.done.as_slice()
        {
            let who = who.trim_start_matches('@').to_string();
            if self.state.members.contains_key(&who) {
                self.discover_options(&who, None);
                self.discover_native_commands(&who);
            }
        }
    }

    pub(super) fn accept_slash(&mut self, item: &SlashItem) {
        if item.insert.is_empty() {
            return;
        }
        let next_text = if item.add_space {
            format!("{} ", item.insert)
        } else {
            item.insert.clone()
        };
        let opens_native = next_text == "//";
        let input = self.active_input();
        input.text = next_text.clone();
        input.cursor = input.text.chars().count();
        self.slash_sel = 0;
        self.slash_dismissed = (!item.add_space && !opens_native).then_some(next_text);
        if let Some(ref member) = item.probe_member {
            self.discover_options(member, None);
            if item.insert.starts_with("/model ") {
                self.discover_native_commands(member);
            }
        }
        if opens_native {
            self.maybe_discover_native_commands();
        }
    }

    pub(super) fn mention_popup(&self) -> Option<MentionPopup> {
        if self.help || (self.focus == Focus::Thread && self.open_thread.is_none()) {
            return None;
        }
        let input = match self.focus {
            Focus::Main => &self.main_input,
            Focus::Thread => &self.thread_input,
            Focus::Dispatch => return None,
        };
        let (at, query) = mention_query(input)?;
        if self.mention_dismissed == Some((self.focus, at)) {
            return None;
        }
        let options = mention_options(&self.state, &query);
        (!options.is_empty()).then_some(MentionPopup {
            focus: self.focus,
            at,
            options,
        })
    }

    /// Replaces the `@partial` token starting at `at` with `@handle `.
    pub(super) fn accept_mention(&mut self, at: usize, handle: &str) {
        let input = self.active_input();
        let chars: Vec<char> = input.text.chars().collect();
        let mut end = at + 1;
        while end < chars.len() && is_handle_char(chars[end]) {
            end += 1;
        }
        let has_space = chars.get(end) == Some(&' ');
        let mut replacement = format!("@{handle}");
        if !has_space {
            replacement.push(' ');
        }
        let (start_b, end_b) = (input.byte_index(at), input.byte_index(end));
        input.text.replace_range(start_b..end_b, &replacement);
        input.cursor = at + replacement.chars().count() + usize::from(has_space);
        self.mention_sel = 0;
    }

    pub(super) fn on_event(&mut self, ev: TermEvent) {
        match ev {
            TermEvent::Key(k) if k.kind != KeyEventKind::Release => self.on_key(k),
            TermEvent::Paste(s) => self.on_paste(&s),
            TermEvent::Mouse(m) => self.on_mouse(m),
            _ => {}
        }
    }

    pub(super) fn on_paste(&mut self, s: &str) {
        self.mention_sel = 0;
        if self.away_summary.is_some()
            || self.leave_prompt.is_some()
            || self.mode_picker.is_some()
            || self.target_picker.is_some()
            || self.pane_filter_picker.is_some()
            || self.msg_action_menu.is_some()
        {
            return;
        }
        if self.switcher.open {
            if self.switcher.renaming.is_some() {
                for ch in s.chars() {
                    if !ch.is_control() && !ch.is_whitespace() {
                        self.switcher.rename_buf.push(ch);
                    }
                }
                return;
            }
            self.switcher.searching = true;
            for ch in s.chars() {
                if !ch.is_control() {
                    self.switcher.query.push(ch);
                    self.switcher.cursor += 1;
                }
            }
            self.switcher.sel = 0;
            return;
        }
        if self.thread_switcher.open {
            self.thread_switcher.searching = true;
            for ch in s.chars() {
                if !ch.is_control() {
                    self.thread_switcher.query.push(ch);
                }
            }
            self.thread_switcher.sel = 0;
            return;
        }
        match self.focus {
            Focus::Main => {
                self.main_input.insert_str(s);
                self.maybe_discover_native_commands();
            }
            Focus::Thread => {
                self.thread_input.insert_str(s);
                self.maybe_discover_native_commands();
            }
            Focus::Dispatch => {}
        }
    }

    pub(super) fn close_help(&mut self) {
        self.help = false;
        self.help_scroll = 0;
    }

    pub(super) fn scroll_help(&mut self, lines: isize) {
        self.help_scroll = self.help_scroll.saturating_add_signed(lines);
    }

    pub(super) fn on_key(&mut self, k: KeyEvent) {
        if self.help {
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => self.close_help(),
                KeyCode::Up | KeyCode::Char('k') => self.scroll_help(-1),
                KeyCode::Down | KeyCode::Char('j') => self.scroll_help(1),
                KeyCode::PageUp => self.scroll_help(-10),
                KeyCode::PageDown | KeyCode::Char(' ') => self.scroll_help(10),
                KeyCode::Home => self.help_scroll = 0,
                KeyCode::End => self.help_scroll = usize::MAX,
                _ => {}
            }
            return;
        }
        if let Some(prompt) = self.leave_prompt {
            let is_ctrl_q =
                k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q');
            let has_mod = k
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            match prompt {
                LeavePrompt::QuitOrDetach => {
                    if is_ctrl_q {
                        self.leave_prompt = None;
                        self.quit = true;
                        return;
                    }
                    if has_mod {
                        return;
                    }
                    match k.code {
                        KeyCode::Esc => self.leave_prompt = None,
                        KeyCode::Char('d' | 'D') if self.daemon_mode => {
                            self.leave_prompt = None;
                            self.detach = true;
                        }
                        KeyCode::Char('q' | 'Q') => {
                            self.leave_prompt = None;
                            self.quit = true;
                        }
                        _ => {}
                    }
                }
                LeavePrompt::DoneLastChannel => {
                    if has_mod {
                        return;
                    }
                    match k.code {
                        KeyCode::Esc => self.leave_prompt = None,
                        KeyCode::Char('n' | 'N') => {
                            self.leave_prompt = None;
                            self.archive_active_channel();
                        }
                        KeyCode::Char('d' | 'D') if self.daemon_mode => {
                            self.leave_prompt = None;
                            self.detach = true;
                        }
                        KeyCode::Char('q' | 'Q') => {
                            self.leave_prompt = None;
                            self.archive_active_channel_for_quit();
                            self.quit = true;
                        }
                        _ => {}
                    }
                }
            }
            return;
        }
        if self.effort.open {
            self.on_key_effort(k);
            return;
        }
        if self.usage.open {
            self.on_key_usage(k);
            return;
        }
        if self.stop_picker {
            if self.running.is_empty() {
                self.stop_picker = false;
            } else {
                self.on_key_stop_picker(k);
                return;
            }
        }
        if self.switcher.open {
            self.on_key_switcher(k);
            return;
        }
        if let Some(sel) = self.mode_picker {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
                self.mode_picker = None;
                self.request_ctrl_q();
                return;
            }
            let n = PermissionPolicy::ALL.len();
            if key_matches(self.keys.cycle_mode, k) {
                self.mode_picker = Some((sel + 1) % n);
                return;
            }
            if k.modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                return;
            }
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => self.mode_picker = None,
                KeyCode::Char('1') => self.select_permission_mode(PermissionPolicy::AcceptEdits),
                KeyCode::Char('2') => self.select_permission_mode(PermissionPolicy::Auto),
                KeyCode::Char('3') => self.select_permission_mode(PermissionPolicy::Yolo),
                KeyCode::Char('4') => self.select_permission_mode(PermissionPolicy::YoloAll),
                KeyCode::Up | KeyCode::Char('k') => self.mode_picker = Some((sel + n - 1) % n),
                KeyCode::Down | KeyCode::Char('j') => self.mode_picker = Some((sel + 1) % n),
                KeyCode::Enter => {
                    let chosen = PermissionPolicy::ALL[sel.min(n - 1)];
                    self.select_permission_mode(chosen);
                }
                _ => {}
            }
            return;
        }
        if let Some(sel) = self.target_picker {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
                self.target_picker = None;
                self.request_ctrl_q();
                return;
            }
            let rows = self.target_picker_rows();
            let n = rows.len().max(1);
            if k.modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                return;
            }
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => self.target_picker = None,
                KeyCode::Up | KeyCode::Char('k') => self.target_picker = Some((sel + n - 1) % n),
                KeyCode::Down | KeyCode::Char('j') => self.target_picker = Some((sel + 1) % n),
                KeyCode::Char('l' | 'L') => {
                    self.apply_target_picker_action(TargetPickerAction::ModeLast);
                }
                KeyCode::Char('a' | 'A') => {
                    self.apply_target_picker_action(TargetPickerAction::ModeAlways);
                }
                KeyCode::Char(c @ '1'..='9') => {
                    let idx = (c as usize) - ('1' as usize);
                    if let Some(act) = rows.get(idx)
                        && !matches!(
                            act,
                            TargetPickerAction::ModeLast | TargetPickerAction::ModeAlways
                        )
                    {
                        self.apply_target_picker_action(act.clone());
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = rows.get(sel.min(n - 1)).cloned() {
                        self.apply_target_picker_action(act);
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some((pane_idx, sel)) = self.pane_filter_picker {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
                self.pane_filter_picker = None;
                self.request_ctrl_q();
                return;
            }
            let choices = self.pane_filter_choices(pane_idx);
            let n = choices.len().max(1);
            if k.modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                return;
            }
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => self.pane_filter_picker = None,
                KeyCode::Up | KeyCode::Char('k') => {
                    self.pane_filter_picker = Some((pane_idx, (sel + n - 1) % n));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.pane_filter_picker = Some((pane_idx, (sel + 1) % n));
                }
                KeyCode::Char(c @ '1'..='9') => {
                    let idx = (c as usize) - ('1' as usize);
                    if let Some(choice) = choices.get(idx).cloned() {
                        self.set_agent_pane_filter(pane_idx, choice);
                    }
                }
                KeyCode::Enter => {
                    if let Some(choice) = choices.get(sel.min(n - 1)).cloned() {
                        self.set_agent_pane_filter(pane_idx, choice);
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(menu) = self.msg_action_menu.as_mut() {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
                self.msg_action_menu = None;
                self.request_ctrl_q();
                return;
            }
            let n = menu.actions.len().max(1);
            let sel = menu.sel.min(n - 1);
            if k.modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                return;
            }
            match k.code {
                KeyCode::Esc | KeyCode::Char('q') => self.msg_action_menu = None,
                KeyCode::Up | KeyCode::Char('k') => {
                    menu.sel = (sel + n - 1) % n;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    menu.sel = (sel + 1) % n;
                }
                KeyCode::Char(c @ '1'..='9') => {
                    let idx = (c as usize) - ('1' as usize);
                    if let Some((_, act)) = menu.actions.get(idx).cloned() {
                        self.apply_msg_action(act);
                    }
                }
                KeyCode::Enter => {
                    if let Some((_, act)) = menu.actions.get(sel).cloned() {
                        self.apply_msg_action(act);
                    }
                }
                _ => {}
            }
            return;
        }
        if self.away_summary.is_some() {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
                self.away_summary = None;
                self.request_ctrl_q();
                return;
            }
            match k.code {
                KeyCode::Enter => self.dismiss_away_summary(true),
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.dismiss_away_summary(false);
                }
                _ => {}
            }
            return;
        }
        if self.focus == Focus::Dispatch {
            self.on_key_dispatch(k);
            return;
        }
        if self.thread_switcher.open {
            self.on_key_thread_switcher(k);
            return;
        }
        if self.trust_card_open() && self.on_key_trust_card(k) {
            return;
        }
        if !self.perm_queue.is_empty() {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
                self.request_ctrl_q();
                return;
            }
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                self.cancel_running();
                return;
            }
            if key_matches(self.keys.cycle_mode, k) {
                self.open_mode_picker();
                return;
            }
            if (k.code == KeyCode::Down
                && k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT))
                || (k.code == KeyCode::End && k.modifiers.contains(KeyModifiers::CONTROL))
            {
                self.jump_to_latest(self.focus == Focus::Thread);
                return;
            }
            let can_always = self.perm_queue.front().is_some_and(|r| r.can_always);
            let choices: Vec<PermissionDecision> = if can_always {
                vec![
                    PermissionDecision::Allow,
                    PermissionDecision::Always,
                    PermissionDecision::Deny,
                ]
            } else {
                vec![PermissionDecision::Allow, PermissionDecision::Deny]
            };
            let n = choices.len();
            let sel = self.perm_sel.min(n - 1);
            // Ignore Ctrl/Alt chords (e.g. Ctrl-A) so they never accidentally
            // trigger single-key approval shortcuts like `[a] Always allow`.
            if k.modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                return;
            }
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.perm_sel = (sel + n - 1) % n;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.perm_sel = (sel + 1) % n;
                }
                KeyCode::PageUp => {
                    if self.perm_expanded {
                        self.perm_scroll = self.perm_scroll.saturating_sub(4);
                    } else if self.focus == Focus::Thread {
                        self.thread_scroll_up = self.thread_scroll_up.saturating_add(8);
                    } else if let Some(p) = self.agent_panes.get_mut(self.active_agent_pane) {
                        p.scroll_up = p.scroll_up.saturating_add(8);
                    } else {
                        self.main_scroll_up = self.main_scroll_up.saturating_add(8);
                    }
                }
                KeyCode::PageDown => {
                    if self.perm_expanded {
                        self.perm_scroll = self.perm_scroll.saturating_add(4);
                    } else if self.focus == Focus::Thread {
                        self.thread_scroll_up = self.thread_scroll_up.saturating_sub(8);
                    } else if let Some(p) = self.agent_panes.get_mut(self.active_agent_pane) {
                        p.scroll_up = p.scroll_up.saturating_sub(8);
                    } else {
                        self.main_scroll_up = self.main_scroll_up.saturating_sub(8);
                    }
                }
                KeyCode::Char('i') | KeyCode::Char('I') => {
                    self.perm_expanded = !self.perm_expanded;
                    self.perm_scroll = 0;
                }
                KeyCode::Enter => {
                    self.resolve_permission(choices[sel]);
                }
                KeyCode::Char('1') | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.resolve_permission(PermissionDecision::Allow);
                }
                KeyCode::Char('2') if can_always => {
                    self.resolve_permission(PermissionDecision::Always);
                }
                KeyCode::Char('a') | KeyCode::Char('A') if can_always => {
                    self.resolve_permission(PermissionDecision::Always);
                }
                KeyCode::Char('2')
                | KeyCode::Char('3')
                | KeyCode::Char('n')
                | KeyCode::Char('N')
                | KeyCode::Esc => {
                    self.resolve_permission(PermissionDecision::Deny);
                }
                _ => {}
            }
            return;
        }
        if !self.question_queue.is_empty() {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
                self.request_ctrl_q();
                return;
            }
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                self.cancel_running();
                return;
            }
            if key_matches(self.keys.cycle_mode, k) {
                self.open_mode_picker();
                return;
            }
            if (k.code == KeyCode::Down
                && k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT))
                || (k.code == KeyCode::End && k.modifiers.contains(KeyModifiers::CONTROL))
            {
                self.jump_to_latest(self.focus == Focus::Thread);
                return;
            }
            let action = if let Some(req) = self.question_queue.front() {
                handle_question_key(req, &mut self.question_ui, k, false)
            } else {
                QuestionAction::None
            };
            if let QuestionAction::Finished(reply) = action {
                self.resolve_question(reply);
            }
            return;
        }
        // Support `C-\ Enter` (universal cross-send), `C-\ l` (threads list),
        // `C-\ p` (post thread outcome), `C-\ q` (quit), `C-\ ?` (help), `C-\ Tab`.
        if self.prefix_armed {
            self.prefix_armed = false;
            match k.code {
                KeyCode::Enter => {
                    self.cross_send();
                    return;
                }
                KeyCode::Char('l') => {
                    self.thread_switcher.open_fresh();
                    return;
                }
                KeyCode::Char('p') => {
                    if let Some(root) = self.open_thread {
                        self.post_thread_outcome(root);
                    } else {
                        self.say("Open a thread first to post its latest answer");
                    }
                    return;
                }
                KeyCode::Char('q') => {
                    self.request_ctrl_q();
                    return;
                }
                KeyCode::Char('?') => {
                    self.help = !self.help;
                    return;
                }
                KeyCode::Tab => {
                    if self.open_thread.is_some() {
                        self.focus = match self.focus {
                            Focus::Main => Focus::Thread,
                            Focus::Thread => Focus::Main,
                            Focus::Dispatch => Focus::Main,
                        };
                    } else if self.agent_panes.len() >= 2 {
                        let vis = self
                            .agent_panes
                            .len()
                            .min(self.max_agent_panes_allowed().max(1));
                        if vis >= 2 {
                            self.active_agent_pane = (self.active_agent_pane + 1) % vis;
                        }
                    }
                    return;
                }
                KeyCode::Char('t') => {
                    self.open_target_picker();
                    return;
                }
                KeyCode::Char('e') => {
                    self.open_effort_picker(None);
                    return;
                }
                KeyCode::Char('a') => {
                    self.open_dispatch_modal();
                    return;
                }
                KeyCode::Char('j') => {
                    if self.open_order.len() > 1 {
                        self.jump_next_attention();
                    } else {
                        self.say("Only 1 channel open — use /new <name> to add another");
                    }
                    return;
                }
                KeyCode::Char(']') => {
                    self.cycle_channel(1);
                    return;
                }
                KeyCode::Char('[') => {
                    self.cycle_channel(-1);
                    return;
                }
                KeyCode::Char('-') => {
                    self.switch_to_previous_channel();
                    return;
                }
                KeyCode::Char('k') => {
                    self.switcher.open_fresh();
                    return;
                }
                KeyCode::Char('b') => {
                    self.toggle_sidebar();
                    return;
                }
                KeyCode::Char('x') | KeyCode::Char('h') => {
                    if !self.agent_panes.is_empty() {
                        self.close_agent_view();
                        self.say("Closed Agent View");
                    } else {
                        self.open_thread = None;
                        self.focus = Focus::Main;
                    }
                    return;
                }
                KeyCode::Char('g' | 'G') => {
                    self.jump_to_latest(self.focus == Focus::Thread);
                    return;
                }
                _ => return,
            }
        }
        if key_matches(self.keys.prefix, k) {
            self.prefix_armed = true;
            return;
        }
        // Tangerine HUD key (Ctrl-T by default; C-\ a also works):
        // opens/closes the multi-channel HUD dispatch modal.
        if self.keys.is_tangerine(k) {
            if self.focus == Focus::Dispatch {
                self.close_dispatch_modal();
            } else if !self.dispatches.is_empty() {
                self.open_dispatch_modal();
            } else {
                self.say("No pending Tangerine dispatches");
            }
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
            self.request_ctrl_q();
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            if !self.running.is_empty() || !self.pending.is_empty() {
                self.cancel_running();
            } else {
                match self.focus {
                    Focus::Main => self.main_input.clear(),
                    Focus::Thread => self.thread_input.clear(),
                    Focus::Dispatch => {}
                }
            }
            return;
        }
        if k.code == KeyCode::Enter && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.cross_send();
            return;
        }
        if key_matches(self.keys.next_channel, k) {
            self.cycle_channel(1);
            return;
        }
        if key_matches(self.keys.prev_channel, k) {
            self.cycle_channel(-1);
            return;
        }
        if key_matches(self.keys.last_channel, k) {
            self.switch_to_previous_channel();
            return;
        }
        if key_matches(self.keys.channels, k) {
            if self.switcher.open {
                self.switcher.close();
            } else {
                self.switcher.open_fresh();
            }
            return;
        }
        if key_matches(self.keys.threads, k) {
            if self.thread_switcher.open {
                self.thread_switcher.close();
            } else {
                self.thread_switcher.open_fresh();
            }
            return;
        }
        if key_matches(self.keys.trace, k) {
            self.tools_expanded = !self.tools_expanded;
            self.expanded_traces.clear();
            for p in &mut self.agent_panes {
                p.expanded_traces.clear();
            }
            let key_hint = if self.keys.trace_label.is_empty() {
                String::new()
            } else if self.tools_expanded {
                format!(" ({} to collapse)", self.keys.trace_label)
            } else {
                format!(" ({} to expand)", self.keys.trace_label)
            };
            self.say(if self.tools_expanded {
                format!("Trace (thinking & tools): full{key_hint}")
            } else {
                format!("Trace (thinking & tools): compact{key_hint}")
            });
            return;
        }
        if k.code == KeyCode::Char('s')
            && k.modifiers.contains(KeyModifiers::CONTROL)
            && !k.modifiers.contains(KeyModifiers::ALT)
        {
            self.toggle_agent_view_split();
            return;
        }
        if let Some(sp) = self.slash_popup() {
            let n = sp.items.len();
            let sel = self.slash_sel.min(n - 1);
            match k.code {
                KeyCode::Up => {
                    self.slash_sel = (sel + n - 1) % n;
                    return;
                }
                KeyCode::Down => {
                    self.slash_sel = (sel + 1) % n;
                    return;
                }
                KeyCode::Tab => {
                    let item = sp.items[sel].clone();
                    if !item.insert.is_empty() {
                        self.accept_slash(&item);
                    }
                    return;
                }
                KeyCode::Enter
                    if !k
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                {
                    let item = sp.items[sel].clone();
                    if item.insert.is_empty() {
                        if sp.query.is_empty() {
                            return;
                        }
                    } else {
                        self.accept_slash(&item);
                        return;
                    }
                }
                KeyCode::Esc => {
                    self.slash_dismissed = Some(self.active_input().text.clone());
                    return;
                }
                _ => {}
            }
        }
        self.slash_sel = 0;
        if let Some(p) = self.mention_popup() {
            let n = p.options.len();
            let sel = self.mention_sel.min(n - 1);
            match k.code {
                KeyCode::Up => {
                    self.mention_sel = (sel + n - 1) % n;
                    return;
                }
                KeyCode::Down => {
                    self.mention_sel = (sel + 1) % n;
                    return;
                }
                // Plain Enter or Tab picks the highlighted entry; Shift/Alt-Enter
                // falls through to insert a newline cleanly.
                KeyCode::Tab => {
                    return self.accept_mention(p.at, &p.options[sel].handle);
                }
                KeyCode::Enter
                    if !k
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                {
                    return self.accept_mention(p.at, &p.options[sel].handle);
                }
                KeyCode::Esc => {
                    self.mention_dismissed = Some((p.focus, p.at));
                    return;
                }
                _ => {}
            }
        }
        self.mention_sel = 0;
        if key_matches(self.keys.cycle_mode, k) {
            self.open_mode_picker();
            return;
        }
        if key_matches(self.keys.send_immediately, k) {
            self.submit_current_steer();
            return;
        }
        match k.code {
            KeyCode::Esc => {
                if self.running.len() >= 2 {
                    self.stop_picker = true;
                } else if !self.running.is_empty() || !self.pending.is_empty() {
                    self.cancel_running();
                } else if self.focus == Focus::Main && self.main_to_thread {
                    self.main_to_thread = false;
                } else if self.open_thread.is_some() {
                    self.open_thread = None;
                    self.focus = Focus::Main;
                }
            }
            KeyCode::Tab if self.open_thread.is_some() => {
                self.focus = match self.focus {
                    Focus::Main => Focus::Thread,
                    Focus::Thread => Focus::Main,
                    Focus::Dispatch => Focus::Main,
                };
            }
            KeyCode::Tab if self.agent_panes.len() >= 2 && self.focus == Focus::Main => {
                let vis = self
                    .agent_panes
                    .len()
                    .min(self.max_agent_panes_allowed().max(1));
                if vis >= 2 {
                    self.active_agent_pane = (self.active_agent_pane + 1) % vis;
                }
            }
            KeyCode::PageUp => match self.focus {
                Focus::Main => {
                    if let Some(p) = self.agent_panes.get_mut(self.active_agent_pane) {
                        p.scroll_up = p.scroll_up.saturating_add(8);
                    } else {
                        self.main_scroll_up = self.main_scroll_up.saturating_add(8);
                    }
                }
                Focus::Thread => self.thread_scroll_up = self.thread_scroll_up.saturating_add(8),
                Focus::Dispatch => {}
            },
            KeyCode::PageDown => match self.focus {
                Focus::Main => {
                    if let Some(p) = self.agent_panes.get_mut(self.active_agent_pane) {
                        p.scroll_up = p.scroll_up.saturating_sub(8);
                    } else {
                        self.main_scroll_up = self.main_scroll_up.saturating_sub(8);
                    }
                }
                Focus::Thread => self.thread_scroll_up = self.thread_scroll_up.saturating_sub(8),
                Focus::Dispatch => {}
            },
            KeyCode::Up if matches!(self.focus, Focus::Main | Focus::Thread) => {
                self.on_up_arrow();
            }
            KeyCode::Down
                if k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && matches!(self.focus, Focus::Main | Focus::Thread) =>
            {
                self.jump_to_latest(self.focus == Focus::Thread);
            }
            KeyCode::End
                if k.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(self.focus, Focus::Main | Focus::Thread) =>
            {
                self.jump_to_latest(self.focus == Focus::Thread);
            }
            KeyCode::Down if matches!(self.focus, Focus::Main | Focus::Thread) => {
                self.on_down_arrow();
            }
            KeyCode::Enter
                if k.modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                self.history_idx = None;
                self.active_input().insert('\n');
            }
            KeyCode::Enter => {
                // Trailing `\` before cursor inserts a newline in every terminal
                // (works even on terminals without Shift-Enter / Kitty protocol).
                let trailing_backslash = {
                    let inp = self.active_input();
                    inp.cursor > 0 && inp.text.chars().nth(inp.cursor - 1) == Some('\\')
                };
                if trailing_backslash {
                    self.history_idx = None;
                    let inp = self.active_input();
                    inp.backspace();
                    inp.insert('\n');
                } else {
                    self.submit_current(false);
                }
            }
            KeyCode::Char('g')
                if k.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(self.focus, Focus::Main | Focus::Thread) =>
            {
                self.request_external_editor();
            }
            KeyCode::Backspace
                if k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.history_idx = None;
                self.active_input().delete_word();
            }
            KeyCode::Backspace => {
                self.history_idx = None;
                if self.focus == Focus::Main && self.main_input.cursor == 0 && self.main_to_thread {
                    self.main_to_thread = false;
                } else if self.focus == Focus::Thread
                    && self.thread_input.cursor == 0
                    && self.thread_also_main
                {
                    self.thread_also_main = false;
                } else {
                    self.active_input().backspace();
                }
            }
            KeyCode::Delete
                if k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.history_idx = None;
                self.active_input().delete_word_forward();
            }
            KeyCode::Delete => {
                self.history_idx = None;
                self.active_input().delete();
            }
            KeyCode::Left
                if k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.active_input().word_left();
            }
            KeyCode::Right
                if k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.active_input().word_right();
            }
            KeyCode::Left => self.active_input().left(),
            KeyCode::Right => self.active_input().right(),
            KeyCode::Home => self.active_input().home(),
            KeyCode::End => self.active_input().end(),
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.history_idx = None;
                self.active_input().clear();
                match self.focus {
                    Focus::Main => self.main_to_thread = false,
                    Focus::Thread => self.thread_also_main = false,
                    Focus::Dispatch => {}
                }
            }
            KeyCode::Char('w' | 'h') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.history_idx = None;
                self.active_input().delete_word();
            }
            KeyCode::Char('d')
                if k.modifiers.contains(KeyModifiers::ALT)
                    && !k.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.history_idx = None;
                self.active_input().delete_word_forward();
            }
            KeyCode::Char('b')
                if k.modifiers.contains(KeyModifiers::ALT)
                    && !k.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.active_input().word_left();
            }
            KeyCode::Char('f')
                if k.modifiers.contains(KeyModifiers::ALT)
                    && !k.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                self.active_input().word_right();
            }
            KeyCode::Char(' ')
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && self.focus == Focus::Main
                    && self.main_input.text == ">>"
                    && self.main_input.cursor == 2 =>
            {
                self.main_input.clear();
                self.main_to_thread = true;
            }
            KeyCode::Char(' ')
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && self.focus == Focus::Thread
                    && self.thread_input.text == "<<"
                    && self.thread_input.cursor == 2 =>
            {
                self.thread_input.clear();
                self.thread_also_main = true;
            }
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.history_idx = None;
                self.active_input().insert(c);
            }
            _ => {}
        }
        self.maybe_discover_native_commands();
    }

    pub(super) fn open_mode_picker(&mut self) {
        self.target_picker = None;
        self.pane_filter_picker = None;
        self.msg_action_menu = None;
        self.mode_picker = Some(self.state.permission_policy.as_u8() as usize);
    }

    pub(super) fn target_picker_rows(&self) -> Vec<TargetPickerAction> {
        let mut rows: Vec<TargetPickerAction> = self
            .state
            .active_members()
            .into_iter()
            .map(|m| TargetPickerAction::Member(m.name.clone()))
            .collect();
        rows.push(TargetPickerAction::All);
        rows.push(TargetPickerAction::ModeLast);
        rows.push(TargetPickerAction::ModeAlways);
        rows
    }

    pub(super) fn open_target_picker(&mut self) {
        self.mode_picker = None;
        self.pane_filter_picker = None;
        self.msg_action_menu = None;
        let rows = self.target_picker_rows();
        let initial = match &self.state.default_target {
            state::DefaultTarget::All => rows
                .iter()
                .position(|r| matches!(r, TargetPickerAction::All))
                .unwrap_or(0),
            _ => {
                let concrete = self.state.default_concrete_member();
                concrete
                    .as_deref()
                    .and_then(|name| {
                        rows.iter()
                            .position(|r| matches!(r, TargetPickerAction::Member(m) if m == name))
                    })
                    .unwrap_or(0)
            }
        };
        self.target_picker = Some(initial);
    }

    pub(super) fn apply_target_picker_action(&mut self, action: TargetPickerAction) {
        match action {
            TargetPickerAction::Member(name) => {
                self.target_picker = None;
                let msg = if matches!(self.state.default_target, state::DefaultTarget::Last)
                    && self.state.members.get(&name).is_some_and(|m| m.enabled)
                {
                    self.state.last_addressed = Some(name);
                    Ok(format!("Default target → {}", self.state.default_label()))
                } else {
                    self.state.set_default(&name)
                };
                if let Ok(msg) = msg {
                    self.say(msg);
                    self.save();
                }
            }
            TargetPickerAction::All => {
                self.target_picker = None;
                if let Ok(msg) = self.state.set_default("all") {
                    self.say(msg);
                    self.save();
                }
            }
            TargetPickerAction::ModeLast => {
                if let Some(m) = self.state.default_concrete_member() {
                    self.state.last_addressed = Some(m);
                }
                self.state.default_target = state::DefaultTarget::Last;
                self.say(format!(
                    "Mode: follow last → {} (switches on @mention)",
                    self.state.default_label()
                ));
                self.save();
            }
            TargetPickerAction::ModeAlways => {
                let target = self
                    .state
                    .default_concrete_member()
                    .or_else(|| self.state.last_addressed.clone())
                    .or_else(|| self.state.active_members().first().map(|m| m.name.clone()));
                if let Some(m) = target {
                    self.state.default_target = state::DefaultTarget::Member(m);
                    self.say(format!(
                        "Mode: always → {} (pinned)",
                        self.state.default_label()
                    ));
                    self.save();
                }
            }
        }
    }

    pub(super) fn select_permission_mode(&mut self, policy: PermissionPolicy) {
        self.mode_picker = None;
        let approved = self.apply_permission_policy(policy);
        let scope = match policy {
            PermissionPolicy::Yolo => " (writer only)",
            PermissionPolicy::YoloAll => " (all)",
            _ => "",
        };
        if let Some(warn) = self.bypass_downgrade_warning(policy) {
            self.say(format!("Mode → {}{scope} · {warn}", policy.as_str()));
        } else if approved > 0 {
            let plural = if approved == 1 { "" } else { "s" };
            self.say(format!(
                "Mode → {}{scope} · auto-approved {approved} pending prompt{plural}",
                policy.as_str()
            ));
        } else if policy == PermissionPolicy::YoloAll {
            self.say("Mode → yolo-all (all non-edit tools auto; not in threads)");
        }
    }

    pub(super) fn on_up_arrow(&mut self) {
        if self.active_input().move_up() {
            return;
        }
        let scope = match self.focus {
            Focus::Main => None,
            Focus::Thread => self.open_thread,
            _ => return,
        };
        let is_empty = match self.focus {
            Focus::Main => self.main_input.text.is_empty(),
            Focus::Thread => self.thread_input.text.is_empty(),
            _ => false,
        };
        // First priority: when input is empty, pop the newest pre-delivery queued
        // message for this pane back into the input box so you can edit or drop it.
        if is_empty
            && let Some(pos) = self
                .state
                .queued_inputs
                .iter()
                .rposition(|q| q.thread_root == scope)
        {
            let q = self.state.queued_inputs.remove(pos);
            match self.focus {
                Focus::Main => {
                    self.main_input.clear();
                    self.main_input.insert_str(&q.text);
                }
                Focus::Thread => {
                    self.thread_input.clear();
                    self.thread_input.insert_str(&q.text);
                    self.thread_also_main = q.also_in_main;
                }
                _ => {}
            }
            self.history_idx = None;
            self.save();
            self.say("Editing queued message (Enter to re-queue · Ctrl-U to drop)");
            return;
        }
        // Fallback: cycle sent-message history.
        if self.input_history.is_empty() || (!is_empty && self.history_idx.is_none()) {
            return;
        }
        let next = match self.history_idx {
            None => self.input_history.len() - 1,
            Some(i) => i.saturating_sub(1),
        };
        self.history_idx = Some(next);
        let text = self.input_history[next].clone();
        let input = self.active_input();
        input.clear();
        input.insert_str(&text);
    }

    pub(super) fn on_down_arrow(&mut self) {
        if self.active_input().move_down() {
            return;
        }
        let Some(idx) = self.history_idx else {
            return;
        };
        if idx + 1 >= self.input_history.len() {
            self.history_idx = None;
            self.active_input().clear();
        } else {
            let next = idx + 1;
            self.history_idx = Some(next);
            let text = self.input_history[next].clone();
            let input = self.active_input();
            input.clear();
            input.insert_str(&text);
        }
    }

    pub(super) fn active_input(&mut self) -> &mut TextInput {
        match self.focus {
            Focus::Main | Focus::Dispatch => &mut self.main_input,
            Focus::Thread => &mut self.thread_input,
        }
    }

    pub(super) fn cross_send(&mut self) {
        match self.focus {
            Focus::Thread => {
                self.thread_also_main = true;
                self.submit_current(true);
            }
            Focus::Dispatch => {}
            Focus::Main => {
                // Start a thread on the latest main message with the typed text.
                let text = self.main_input.take();
                let text = text.trim().to_string();
                if text.is_empty() {
                    if let Some(last) = self.state.main_messages().last().map(|m| m.id) {
                        self.open_thread_pane(last);
                    }
                    return;
                }
                if let Some(root_id) = self.state.main_messages().last().map(|m| m.id) {
                    self.open_thread_pane(root_id);
                    self.send_user_message(&text, Some(root_id), false);
                } else {
                    self.send_user_message(&text, None, false);
                }
            }
        }
    }

    pub(super) fn submit_current(&mut self, force_also_main: bool) {
        match self.focus {
            Focus::Main => {
                let to_thread = std::mem::take(&mut self.main_to_thread);
                let raw = self.main_input.take();
                let text = raw.trim();
                if text.is_empty() {
                    return;
                }
                if !to_thread && let Some(native) = unwrap_native_slash(text) {
                    self.send_user_message(&native, None, false);
                    return;
                }
                if !to_thread && let Some(rest) = text.strip_prefix('/') {
                    self.run_slash(rest);
                    return;
                }
                // `>> <text>` (or active `main_to_thread` mode) diverts directly
                // into a new thread on the latest message.
                let diverted = if to_thread {
                    Some(text)
                } else {
                    text.strip_prefix(">> ").map(str::trim)
                };
                if let Some(body) = diverted {
                    if body.is_empty() {
                        return;
                    }
                    if let Some(root_id) = self.state.main_messages().last().map(|m| m.id) {
                        self.open_thread_pane(root_id);
                        self.send_user_message(body, Some(root_id), false);
                        return;
                    }
                }
                let text = text
                    .strip_prefix("\\>> ")
                    .map(|r| format!(">> {r}"))
                    .unwrap_or_else(|| text.to_string());
                self.send_user_message(&text, None, false);
            }
            Focus::Dispatch => {}
            Focus::Thread => {
                let Some(root_id) = self.open_thread else {
                    self.focus = Focus::Main;
                    return;
                };
                let raw = self.thread_input.take();
                let text = raw.trim();
                if text.is_empty() {
                    return;
                }
                if let Some(native) = unwrap_native_slash(text) {
                    let also = force_also_main || self.thread_also_main;
                    self.thread_also_main = false;
                    self.thread_scroll_up = 0;
                    self.send_user_message(&native, Some(root_id), also);
                    return;
                }
                if let Some(rest) = text.strip_prefix('/') {
                    self.run_slash(rest);
                    return;
                }
                let (sigil_main, clean) = if let Some(rest) = text.strip_prefix("<< ") {
                    (true, rest.trim().to_string())
                } else if let Some(rest) = text.strip_prefix("\\<< ") {
                    (false, format!("<< {rest}"))
                } else {
                    (false, text.to_string())
                };
                if clean.is_empty() {
                    return;
                }
                let also = force_also_main || self.thread_also_main || sigil_main;
                self.thread_also_main = false;
                self.thread_scroll_up = 0;
                self.send_user_message(&clean, Some(root_id), also);
            }
        }
    }

    pub(super) fn submit_current_steer(&mut self) {
        match self.focus {
            Focus::Main => {
                let raw = self.main_input.take();
                let text = raw.trim();
                if text.is_empty() {
                    return;
                }
                if let Some(native) = unwrap_native_slash(text) {
                    self.steer_user_message(&native, None, false);
                    return;
                }
                if let Some(rest) = text.strip_prefix('/') {
                    self.run_slash(rest);
                    return;
                }
                self.steer_user_message(text, None, false);
            }
            Focus::Thread => {
                let Some(root_id) = self.open_thread else {
                    self.focus = Focus::Main;
                    return;
                };
                let raw = self.thread_input.take();
                let text = raw.trim();
                if text.is_empty() {
                    return;
                }
                if let Some(native) = unwrap_native_slash(text) {
                    let also = self.thread_also_main;
                    self.thread_also_main = false;
                    self.thread_scroll_up = 0;
                    self.steer_user_message(&native, Some(root_id), also);
                    return;
                }
                if let Some(rest) = text.strip_prefix('/') {
                    self.run_slash(rest);
                    return;
                }
                let also = self.thread_also_main;
                self.thread_also_main = false;
                self.thread_scroll_up = 0;
                self.steer_user_message(text, Some(root_id), also);
            }
            Focus::Dispatch => {}
        }
    }

    /// Delivers a user message immediately even when target agent(s) are busy:
    /// - Bidirectional CLI (`claude --input-format stream-json`): writes the
    ///   user message directly to the running process's open stdin pipe.
    /// - Non-bidirectional CLI (`agy`): cancels just that agent's in-flight
    ///   turn and immediately resumes its session with the steering message.
    /// - Idle targets: starts normally right away.
    pub(super) fn steer_user_message(
        &mut self,
        text: &str,
        thread_root: Option<u64>,
        also_in_main: bool,
    ) {
        let targets = self.state.resolve_user_targets(text);
        if targets.is_empty() {
            return self.say("No active agents in channel");
        }
        let any_running = targets.iter().any(|t| self.running.contains_key(t));
        if !any_running {
            self.send_user_message(text, thread_root, also_in_main);
            return;
        }
        if self.input_history.last().map(String::as_str) != Some(text) {
            self.input_history.push(text.to_string());
        }
        self.history_idx = None;
        self.notice = None;
        self.state.interrupted = false;
        if thread_root.is_none() {
            self.state.maybe_auto_name(text);
        }
        if targets.len() == 1 {
            self.state.last_addressed = Some(targets[0].clone());
        }
        let msg_id = self
            .state
            .push_message("you", "", text, thread_root, also_in_main, false);
        self.state.set_msg_targets(msg_id, targets.clone());
        if thread_root.is_none() {
            self.jump_panes_for_targets(&targets);
        }
        self.state.mark_read();
        self.save();

        let mut steered_live = Vec::new();
        let mut steered_restart = Vec::new();
        for target in targets {
            let wire_text = state::extract_native_slash(text)
                .map(str::to_string)
                .unwrap_or_else(|| format!("[you]: {text}"));
            let live_sent = self
                .running
                .get(&target)
                .filter(|r| r.thread_root == thread_root)
                .and_then(|r| r.steer.as_ref())
                .is_some_and(|tx| tx.send(wire_text).is_ok());
            if live_sent {
                if thread_root.is_none()
                    && let Some(m) = self.state.members.get_mut(&target)
                {
                    m.last_seen_id = m.last_seen_id.max(msg_id);
                }
                steered_live.push(format!("@{target}"));
            } else {
                if self.running.contains_key(&target) {
                    self.cancel_member_with_tag(&target, "[interrupted to steer]");
                    steered_restart.push(format!("@{target}"));
                }
                push_pending_coalesced(
                    &self.state,
                    &mut self.pending,
                    PendingTurn {
                        member: target,
                        thread_root,
                        up_to_msg_id: msg_id,
                        auto_hops: 0,
                        also_main: thread_root.is_some() && also_in_main,
                        barrier_id: None,
                    },
                );
            }
        }
        self.save();
        self.pump_all_queues();
        let mut notes = Vec::new();
        if !steered_live.is_empty() {
            notes.push(format!("Steered {} mid-turn", steered_live.join(", ")));
        }
        if !steered_restart.is_empty() {
            notes.push(format!(
                "Interrupted & steered {}",
                steered_restart.join(", ")
            ));
        }
        if !notes.is_empty() {
            self.say(notes.join(" · "));
        }
    }

    pub(super) fn send_user_message(
        &mut self,
        text: &str,
        thread_root: Option<u64>,
        also_in_main: bool,
    ) {
        let targets = self.state.resolve_user_targets(text);
        if targets.is_empty() {
            return self.say("No active agents in channel");
        }
        // The message waits in the queue until the folder is trusted.
        self.require_trust();
        if self.input_history.last().map(String::as_str) != Some(text) {
            self.input_history.push(text.to_string());
        }
        self.history_idx = None;
        self.notice = None;
        self.state.interrupted = false;
        if thread_root.is_none() {
            self.state.maybe_auto_name(text);
        }
        if targets.len() == 1 {
            self.state.last_addressed = Some(targets[0].clone());
        }

        // If every resolved target is currently busy (running or waiting on a
        // same-repo writer lock), hold the message in the pre-delivery queue so
        // the user can press ↑ to edit/drop it and all queued messages batch in
        // a single turn once the agent frees up.
        let all_busy = targets
            .iter()
            .all(|t| self.member_busy_for_scope(t, thread_root));
        if all_busy {
            self.state.queued_inputs.push(QueuedMessage {
                text: text.to_string(),
                thread_root,
                also_in_main,
                targets,
            });
            self.save();
            return;
        }

        // Preserve ordering: flush any already-queued items in this scope first.
        let mut remaining = Vec::new();
        let mut flushed_targets: Vec<(String, u64, bool)> = Vec::new();
        for q in std::mem::take(&mut self.state.queued_inputs) {
            if q.thread_root == thread_root {
                let qid = self.state.push_message(
                    "you",
                    "",
                    &q.text,
                    q.thread_root,
                    q.also_in_main,
                    false,
                );
                self.state.set_msg_targets(qid, q.targets.clone());
                for t in q.targets {
                    flushed_targets.push((t, qid, q.thread_root.is_some() && q.also_in_main));
                }
            } else {
                remaining.push(q);
            }
        }
        self.state.queued_inputs = remaining;

        let msg_id = self
            .state
            .push_message("you", "", text, thread_root, also_in_main, false);
        self.state.set_msg_targets(msg_id, targets.clone());
        if thread_root.is_none() {
            self.jump_panes_for_targets(&targets);
        }
        self.state.mark_read();
        self.save();

        for (target, up_to, also_main) in flushed_targets {
            push_pending_coalesced(
                &self.state,
                &mut self.pending,
                PendingTurn {
                    member: target,
                    thread_root,
                    up_to_msg_id: up_to,
                    auto_hops: 0,
                    also_main,
                    barrier_id: None,
                },
            );
        }
        for target in targets {
            push_pending_coalesced(
                &self.state,
                &mut self.pending,
                PendingTurn {
                    member: target,
                    thread_root,
                    up_to_msg_id: msg_id,
                    auto_hops: 0,
                    also_main: thread_root.is_some() && also_in_main,
                    barrier_id: None,
                },
            );
        }
        self.pump_all_queues();
    }

    pub(super) fn main_draft_targets(&self) -> Vec<String> {
        self.state.resolve_user_targets(&self.main_input.text)
    }

    pub(super) fn main_prompt_spans(&self) -> (Vec<Span<'static>>, usize) {
        let color = self.target_color();
        let bold = Style::default().fg(color).add_modifier(Modifier::BOLD);
        if self.main_to_thread || self.main_input.text.trim_start().starts_with(">> ") {
            let text = " ↳ new thread > ".to_string();
            let w = UnicodeWidthStr::width(text.as_str());
            return (vec![Span::styled(text, bold)], w);
        }
        let explicit = self.state.resolve_mentions(&self.main_input.text, None);
        if !explicit.is_empty() {
            if explicit.len() == 1 {
                let text = format!(" → {} > ", explicit[0]);
                let w = UnicodeWidthStr::width(text.as_str());
                return (vec![Span::styled(text, bold)], w);
            }
            let mut spans = vec![Span::styled(" → ", bold)];
            let mut w = UnicodeWidthStr::width(" → ");
            for (i, name) in explicit.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::styled(", ", Style::default().fg(Color::DarkGray)));
                    w += 2;
                }
                let c = member_color(&self.state, name);
                w += UnicodeWidthStr::width(name.as_str());
                spans.push(Span::styled(
                    name.clone(),
                    Style::default().fg(c).add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(" > ", bold));
            w += UnicodeWidthStr::width(" > ");
            return (spans, w);
        }
        let hovered = self
            .prompt_target_hit
            .is_some_and(|r| self.hover.is_some_and(|p| r.contains(p)));
        let label_style = if hovered {
            bold.add_modifier(Modifier::UNDERLINED)
        } else {
            bold
        };
        let muted = if hovered {
            Style::default()
                .fg(Color::Gray)
                .add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        let mut spans = vec![Span::styled(" → ", bold)];
        let mut w = UnicodeWidthStr::width(" → ");
        match &self.state.default_target {
            state::DefaultTarget::All => {
                spans.push(Span::styled("all", label_style));
                w += 3;
            }
            state::DefaultTarget::Last => {
                let name = self
                    .state
                    .default_concrete_member()
                    .unwrap_or_else(|| "last".into());
                w += UnicodeWidthStr::width(name.as_str());
                spans.push(Span::styled(name, label_style));
                spans.push(Span::styled(" (last)", muted));
                w += UnicodeWidthStr::width(" (last)");
            }
            state::DefaultTarget::Member(name) => {
                w += UnicodeWidthStr::width(name.as_str());
                spans.push(Span::styled(name.clone(), label_style));
            }
        }
        spans.push(Span::styled(" ▾", muted));
        w += UnicodeWidthStr::width(" ▾");
        spans.push(Span::styled(" > ", bold));
        w += UnicodeWidthStr::width(" > ");
        (spans, w)
    }

    pub(super) fn color_for_targets(&self, targets: &[String]) -> Color {
        match targets {
            [one] => member_color(&self.state, one),
            [] => Color::DarkGray,
            _ => Color::White,
        }
    }

    /// Colour of whoever the current main-channel draft would go to, so the
    /// input prompt and divider match that agent. Several targets (`all` or
    /// multiple `@mentions`) get a neutral colour rather than one agent's.
    pub(super) fn target_color(&self) -> Color {
        self.color_for_targets(&self.main_draft_targets())
    }
}
