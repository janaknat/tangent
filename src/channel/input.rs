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
        for ch in s.chars() {
            if ch == '\r' || ch == '\n' {
                self.insert(' ');
            } else if !ch.is_control() {
                self.insert(ch);
            }
        }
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

    pub(super) fn delete_word(&mut self) {
        while self.cursor > 0 && self.char_at(self.cursor - 1) == Some(' ') {
            self.backspace();
        }
        while self.cursor > 0 && self.char_at(self.cursor - 1) != Some(' ') {
            self.backspace();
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
        self.cursor = 0;
    }

    pub(super) fn end(&mut self) {
        self.cursor = self.text.chars().count();
    }

    pub(super) fn byte_index(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(self.text.len())
    }

    pub(super) fn char_at(&self, char_idx: usize) -> Option<char> {
        self.text.chars().nth(char_idx)
    }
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
        desc: "toggle Do Not Disturb for Tangerine HUD (C-\\ d)",
        takes_args: false,
    },
    SlashOption {
        name: "add",
        desc: "add extra agent instance <claude|gemini> or <name> [claude|gemini] [--model M]",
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
        name: "sh",
        desc: "open wide interactive shell (vi auto-hooked)",
        takes_args: false,
    },
    SlashOption {
        name: "tangerine",
        desc: "open inline Tangerine panel in shell/Vim",
        takes_args: false,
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
        name: "permissions",
        desc: "set writer approval mode <accept-edits|auto|yolo>",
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
        desc: "pick each agent's reasoning effort [member] [level|default]",
        takes_args: true,
    },
    SlashOption {
        name: "trace",
        desc: "toggle full thinking & tool trace [on|off]",
        takes_args: false,
    },
    SlashOption {
        name: "tools",
        desc: "toggle full thinking & tool trace (alias of /trace)",
        takes_args: false,
    },
    SlashOption {
        name: "threads",
        desc: "open searchable threads switcher (Ctrl-L / C-\\ l)",
        takes_args: false,
    },
    SlashOption {
        name: "thread",
        desc: "open side thread by number <N>",
        takes_args: true,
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
];

/// Returns the partial command name when typing `/cmd` at the start of an input
/// box (before any space), so typing `/` pops the command autocomplete list.
pub(super) fn slash_query(input: &TextInput) -> Option<String> {
    let trimmed = input.text.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    if rest.contains(char::is_whitespace) {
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

pub(super) struct SlashPopup {
    pub(super) focus: Focus,
    pub(super) query: String,
    pub(super) options: Vec<&'static SlashOption>,
}

pub(super) struct MentionPopup {
    pub(super) focus: Focus,
    pub(super) at: usize,
    pub(super) options: Vec<MentionOption>,
}

pub(super) fn compact_single_paragraph(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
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
            || self.thread_switcher.open
            || !self.perm_queue.is_empty()
            || matches!(self.focus, Focus::Vim | Focus::Tangerine)
            || (self.focus == Focus::Thread && self.open_thread.is_none())
            || self.slash_dismissed
        {
            return None;
        }
        let input = match self.focus {
            Focus::Main => &self.main_input,
            Focus::Thread => &self.thread_input,
            Focus::Vim | Focus::Tangerine | Focus::Dispatch => return None,
        };
        let query = slash_query(input)?;
        let options = slash_options(&query);
        (!options.is_empty()).then_some(SlashPopup {
            focus: self.focus,
            query,
            options,
        })
    }

    pub(super) fn accept_slash(&mut self, opt: &SlashOption, execute_if_no_args: bool) {
        if execute_if_no_args && !opt.takes_args {
            self.active_input().clear();
            self.slash_sel = 0;
            self.slash_dismissed = false;
            self.run_slash(opt.name);
            return;
        }
        let input = self.active_input();
        input.text = if opt.takes_args {
            format!("/{} ", opt.name)
        } else {
            format!("/{}", opt.name)
        };
        input.cursor = input.text.chars().count();
        self.slash_sel = 0;
        self.slash_dismissed = !opt.takes_args;
    }

    pub(super) fn mention_popup(&self) -> Option<MentionPopup> {
        if self.help
            || matches!(self.focus, Focus::Vim | Focus::Tangerine)
            || (self.focus == Focus::Thread && self.open_thread.is_none())
        {
            return None;
        }
        let input = match self.focus {
            Focus::Main => &self.main_input,
            Focus::Thread => &self.thread_input,
            Focus::Vim | Focus::Tangerine | Focus::Dispatch => return None,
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
            Focus::Main => self.main_input.insert_str(s),
            Focus::Thread => self.thread_input.insert_str(s),
            Focus::Vim => {
                if let Some(v) = &mut self.vim {
                    v.write_bytes(s.as_bytes());
                }
            }
            Focus::Tangerine => self.tangerine.input.insert_str(s),
            Focus::Dispatch => {}
        }
    }

    pub(super) fn on_key(&mut self, k: KeyEvent) {
        if self.help {
            if matches!(
                k.code,
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?')
            ) {
                self.help = false;
            }
            return;
        }
        if self.effort.open {
            self.on_key_effort(k);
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
        if self.focus == Focus::Dispatch {
            self.on_key_dispatch(k);
            return;
        }
        if self.thread_switcher.open {
            self.on_key_thread_switcher(k);
            return;
        }
        if !self.perm_queue.is_empty() {
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
                self.deny_all_permissions();
                self.quit = true;
                return;
            }
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                self.cancel_running();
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
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    self.perm_sel = (sel + n - 1) % n;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.perm_sel = (sel + 1) % n;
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
                self.dismiss_all_questions();
                self.quit = true;
                return;
            }
            if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                self.cancel_running();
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
                    if !self.threads_blocked_by_vim() {
                        self.thread_switcher.open_fresh();
                    }
                    return;
                }
                KeyCode::Char('p') => {
                    if self.tangerine.open {
                        self.promote_tangerine_to_main(None);
                    } else if let Some(root) = self.open_thread {
                        self.post_thread_outcome(root);
                    } else {
                        self.say("Open a thread or Tangerine note first to post to main");
                    }
                    return;
                }
                KeyCode::Char('q') => {
                    self.quit = true;
                    return;
                }
                KeyCode::Char('?') => {
                    self.help = !self.help;
                    return;
                }
                KeyCode::Tab => {
                    if self.vim.is_some() {
                        self.tangerine.open = false;
                        self.focus = match self.focus {
                            Focus::Vim | Focus::Tangerine => Focus::Main,
                            Focus::Main | Focus::Thread | Focus::Dispatch => Focus::Vim,
                        };
                    } else if self.open_thread.is_some() {
                        self.focus = match self.focus {
                            Focus::Main => Focus::Thread,
                            Focus::Thread => Focus::Main,
                            Focus::Vim | Focus::Tangerine | Focus::Dispatch => Focus::Main,
                        };
                    }
                    return;
                }
                KeyCode::Char('a') => {
                    self.open_dispatch_modal();
                    return;
                }
                KeyCode::Char('j') => {
                    if self.open_order.len() > 1 {
                        self.jump_next_attention();
                    } else if self.vim.is_some() {
                        if self.tangerine.open {
                            self.tangerine.open = false;
                            self.focus = Focus::Vim;
                        } else {
                            self.open_tangerine();
                        }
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
                KeyCode::Char('d') => {
                    self.toggle_dnd();
                    return;
                }
                KeyCode::Char('t') => {
                    if self.tangerine.open {
                        self.tangerine.open = false;
                        self.focus = if self.vim.is_some() {
                            Focus::Vim
                        } else {
                            Focus::Main
                        };
                    } else {
                        self.open_tangerine();
                    }
                    return;
                }
                KeyCode::Char('\\') | KeyCode::Char('4') => {
                    if self.focus == Focus::Vim
                        && let Some(v) = &mut self.vim
                    {
                        v.write_bytes(&[0x1c]);
                    }
                    return;
                }
                KeyCode::Char('x') | KeyCode::Char('h') => {
                    if matches!(self.focus, Focus::Vim | Focus::Tangerine) && self.vim.is_some() {
                        self.close_vim();
                    } else {
                        self.open_thread = None;
                        self.focus = Focus::Main;
                    }
                    return;
                }
                _ => return,
            }
        }
        if key_matches(self.keys.prefix, k) {
            self.prefix_armed = true;
            return;
        }
        // Tangerine key (Ctrl-T by default; C-\ a / C-\ t always work):
        // - If the Tangerine HUD dispatch modal is focused, toggles it closed.
        // - If inline Tangerine (in Vim/shell) is open, toggles it closed.
        // - If any background channel has a pending HUD dispatch, opens the modal
        //   (works from main chat, side threads, or Vim).
        // - Otherwise, if Vim/shell is open, toggles inline Tangerine.
        if self.keys.is_tangerine(k) {
            if self.focus == Focus::Dispatch {
                self.close_dispatch_modal();
            } else if self.tangerine.open {
                self.tangerine.open = false;
                self.focus = if self.vim.is_some() {
                    Focus::Vim
                } else {
                    Focus::Main
                };
            } else if !self.dispatches.is_empty() {
                self.open_dispatch_modal();
            } else if self.vim.is_some() {
                self.open_tangerine();
            } else {
                self.say("No pending Tangerine dispatches");
            }
            return;
        }
        if self.focus == Focus::Vim {
            if let Some(v) = &mut self.vim {
                // In Vim Normal mode, Tab symmetrically jumps back to #tangent
                // (in Insert/Visual/Command mode Tab still goes straight to Vim).
                if k.code == KeyCode::Tab && k.modifiers.is_empty() {
                    v.refresh_context();
                    if v.in_normal_mode() {
                        self.focus = Focus::Main;
                        return;
                    }
                }
                v.write_key(k);
            } else {
                self.focus = Focus::Main;
            }
            return;
        }
        if self.focus == Focus::Tangerine {
            match k.code {
                KeyCode::Esc => {
                    if self.tangerine.streaming {
                        self.cancel_tangerine();
                    } else {
                        self.tangerine.open = false;
                        self.focus = if self.vim.is_some() {
                            Focus::Vim
                        } else {
                            Focus::Main
                        };
                    }
                }
                KeyCode::Enter => self.submit_tangerine(),
                KeyCode::PageUp => {
                    self.tangerine.scroll_up = self.tangerine.scroll_up.saturating_add(2)
                }
                KeyCode::PageDown => {
                    self.tangerine.scroll_up = self.tangerine.scroll_up.saturating_sub(2);
                }
                KeyCode::Backspace => self.tangerine.input.backspace(),
                KeyCode::Delete => self.tangerine.input.delete(),
                KeyCode::Left => self.tangerine.input.left(),
                KeyCode::Right => self.tangerine.input.right(),
                KeyCode::Home => self.tangerine.input.home(),
                KeyCode::End => self.tangerine.input.end(),
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.tangerine.input.clear();
                }
                KeyCode::Char('w') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.tangerine.input.delete_word();
                }
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    if self.tangerine.streaming {
                        self.cancel_tangerine();
                    } else {
                        self.tangerine.input.clear();
                    }
                }
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.tangerine.input.insert(c);
                }
                _ => {}
            }
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('q') {
            self.quit = true;
            return;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            if !self.running.is_empty() || !self.pending.is_empty() {
                self.cancel_running();
            } else {
                match self.focus {
                    Focus::Main => self.main_input.clear(),
                    Focus::Thread => self.thread_input.clear(),
                    Focus::Tangerine => self.tangerine.input.clear(),
                    Focus::Vim | Focus::Dispatch => {}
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
            } else if !self.threads_blocked_by_vim() {
                self.thread_switcher.open_fresh();
            }
            return;
        }
        if key_matches(self.keys.trace, k) {
            self.tools_expanded = !self.tools_expanded;
            self.expanded_traces.clear();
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
            && self.focus == Focus::Thread
        {
            self.thread_also_main = !self.thread_also_main;
            return;
        }
        if let Some(sp) = self.slash_popup() {
            let n = sp.options.len();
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
                    return self.accept_slash(sp.options[sel], false);
                }
                KeyCode::Enter => {
                    let opt = sp.options[sel];
                    // If the user typed a no-arg command or picked one from the
                    // list with Enter, run it; if it takes args, fill `/cmd `.
                    let exact_or_no_args = !opt.takes_args || opt.name == sp.query;
                    if exact_or_no_args && !opt.takes_args {
                        return self.accept_slash(opt, true);
                    }
                    if opt.name != sp.query {
                        return self.accept_slash(opt, false);
                    }
                }
                KeyCode::Esc => {
                    self.slash_dismissed = true;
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
                // Enter picks the highlighted entry even when the handle is
                // already typed out in full; the next Enter sends.
                KeyCode::Tab | KeyCode::Enter => {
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
            self.cycle_permissions();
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
            KeyCode::Tab if self.vim.is_some() => {
                self.focus = Focus::Vim;
            }
            KeyCode::Tab if self.open_thread.is_some() => {
                self.focus = match self.focus {
                    Focus::Main => Focus::Thread,
                    Focus::Thread => Focus::Main,
                    Focus::Vim | Focus::Tangerine | Focus::Dispatch => Focus::Main,
                };
            }
            KeyCode::PageUp => match self.focus {
                Focus::Main => self.main_scroll_up = self.main_scroll_up.saturating_add(8),
                Focus::Thread => self.thread_scroll_up = self.thread_scroll_up.saturating_add(8),
                Focus::Tangerine => {
                    self.tangerine.scroll_up = self.tangerine.scroll_up.saturating_add(4)
                }
                Focus::Vim | Focus::Dispatch => {}
            },
            KeyCode::PageDown => match self.focus {
                Focus::Main => self.main_scroll_up = self.main_scroll_up.saturating_sub(8),
                Focus::Thread => self.thread_scroll_up = self.thread_scroll_up.saturating_sub(8),
                Focus::Tangerine => {
                    self.tangerine.scroll_up = self.tangerine.scroll_up.saturating_sub(4)
                }
                Focus::Vim | Focus::Dispatch => {}
            },
            KeyCode::Up if matches!(self.focus, Focus::Main | Focus::Thread) => {
                self.on_up_arrow();
            }
            KeyCode::Down if matches!(self.focus, Focus::Main | Focus::Thread) => {
                self.on_down_arrow();
            }
            KeyCode::Enter => self.submit_current(false),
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
            KeyCode::Delete => {
                self.history_idx = None;
                self.active_input().delete();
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
                    Focus::Vim | Focus::Tangerine | Focus::Dispatch => {}
                }
            }
            KeyCode::Char('w') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.history_idx = None;
                self.active_input().delete_word();
            }
            KeyCode::Char(' ')
                if !k.modifiers.contains(KeyModifiers::CONTROL)
                    && self.focus == Focus::Main
                    && self.vim.is_none()
                    && self.main_input.text == ">>"
                    && self.main_input.cursor == 2 =>
            {
                self.main_input.clear();
                self.main_to_thread = true;
            }
            KeyCode::Char(' ')
                if !k.modifiers.contains(KeyModifiers::CONTROL)
                    && self.focus == Focus::Thread
                    && self.thread_input.text == "<<"
                    && self.thread_input.cursor == 2 =>
            {
                self.thread_input.clear();
                self.thread_also_main = true;
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                self.history_idx = None;
                self.active_input().insert(c);
            }
            _ => {}
        }
    }

    pub(super) fn cycle_permissions(&mut self) {
        self.state.permission_policy = self.state.permission_policy.next();
        self.save();
    }

    pub(super) fn on_up_arrow(&mut self) {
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
            Focus::Main | Focus::Vim | Focus::Dispatch => &mut self.main_input,
            Focus::Thread => &mut self.thread_input,
            Focus::Tangerine => &mut self.tangerine.input,
        }
    }

    pub(super) fn cross_send(&mut self) {
        match self.focus {
            Focus::Thread => {
                self.thread_also_main = true;
                self.submit_current(true);
            }
            Focus::Vim | Focus::Tangerine | Focus::Dispatch => {}
            Focus::Main => {
                if self.threads_blocked_by_vim() {
                    return;
                }
                // Start a thread on the latest main message with the typed text.
                let text = self.main_input.take();
                let text = text.trim().to_string();
                if text.is_empty() {
                    if let Some(last) = self.state.main_messages().last().map(|m| m.id) {
                        self.open_thread = Some(last);
                        self.focus = Focus::Thread;
                        self.thread_scroll_up = 0;
                    }
                    return;
                }
                if let Some(root_id) = self.state.main_messages().last().map(|m| m.id) {
                    self.open_thread = Some(root_id);
                    self.focus = Focus::Thread;
                    self.thread_scroll_up = 0;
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
                    if self.threads_blocked_by_vim() {
                        return;
                    }
                    if body.is_empty() {
                        return;
                    }
                    if let Some(root_id) = self.state.main_messages().last().map(|m| m.id) {
                        self.open_thread = Some(root_id);
                        self.focus = Focus::Thread;
                        self.thread_scroll_up = 0;
                        self.send_user_message(body, Some(root_id), false);
                        return;
                    }
                }
                let text = text
                    .strip_prefix("\\>> ")
                    .map(|r| format!(">> {r}"))
                    .unwrap_or_else(|| text.to_string());
                self.main_scroll_up = 0;
                self.send_user_message(&text, None, false);
            }
            Focus::Vim | Focus::Tangerine | Focus::Dispatch => {}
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
                if let Some(rest) = text.strip_prefix('/') {
                    self.run_slash(rest);
                    return;
                }
                self.main_scroll_up = 0;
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
                if let Some(rest) = text.strip_prefix('/') {
                    self.run_slash(rest);
                    return;
                }
                let also = self.thread_also_main;
                self.thread_also_main = false;
                self.thread_scroll_up = 0;
                self.steer_user_message(text, Some(root_id), also);
            }
            Focus::Vim | Focus::Tangerine | Focus::Dispatch => {}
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
        self.state.mark_read();
        self.save();

        let mut steered_live = Vec::new();
        let mut steered_restart = Vec::new();
        for target in targets {
            let live_sent = self
                .running
                .get(&target)
                .filter(|r| r.thread_root == thread_root)
                .and_then(|r| r.steer.as_ref())
                .is_some_and(|tx| tx.send(format!("[you]: {text}")).is_ok());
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
                    &mut self.pending,
                    PendingTurn {
                        member: target,
                        thread_root,
                        up_to_msg_id: msg_id,
                        auto_hops: 0,
                        also_main: thread_root.is_some() && also_in_main,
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
        if self.input_history.last().map(String::as_str) != Some(text) {
            self.input_history.push(text.to_string());
        }
        self.history_idx = None;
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
        self.state.mark_read();
        self.save();

        for (target, up_to, also_main) in flushed_targets {
            push_pending_coalesced(
                &mut self.pending,
                PendingTurn {
                    member: target,
                    thread_root,
                    up_to_msg_id: up_to,
                    auto_hops: 0,
                    also_main,
                },
            );
        }
        for target in targets {
            push_pending_coalesced(
                &mut self.pending,
                PendingTurn {
                    member: target,
                    thread_root,
                    up_to_msg_id: msg_id,
                    auto_hops: 0,
                    also_main: thread_root.is_some() && also_in_main,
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
        let text = format!(" → {} > ", self.state.default_label());
        let w = UnicodeWidthStr::width(text.as_str());
        (vec![Span::styled(text, bold)], w)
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
