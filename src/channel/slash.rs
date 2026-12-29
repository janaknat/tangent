//! Slash commands.

use super::*;

/// `/opt <member> [filter]` text from the discovery caches.
pub(super) fn options_listing(state: &ChannelState, member: &str, filter: &str) -> String {
    let Some(m) = state.members.get(member) else {
        return format!("@{member} is no longer in this channel");
    };
    let (flags, session) = options::cached_specs(m.kind, &m.command);
    options::render_listing(
        &m.name,
        m.kind,
        &m.model,
        &m.options,
        &flags,
        session.as_deref(),
        filter,
    )
}

impl ChannelApp {
    /// One line per member with the options set in this channel.
    pub(super) fn options_summary(&self) -> String {
        let list = self
            .state
            .members
            .values()
            .filter(|m| m.enabled)
            .map(|m| {
                if m.options.is_empty() {
                    format!("@{}: defaults", m.name)
                } else {
                    let set: Vec<String> =
                        m.options.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    format!("@{}: {}", m.name, set.join(" "))
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        format!("Options: {list} (`/opt <member>` lists everything it supports)")
    }

    /// Posts `/opt <member> [filter]`, discovering the CLI's options in the
    /// background the first time.
    pub(super) fn show_options(&mut self, member: &str, filter: &str) {
        if self.discover_options(member, Some(filter.to_string())) {
            self.say(format!("Reading @{member}'s options…"));
        } else if self.state.members.contains_key(member) {
            let text = options_listing(&self.state, member, filter);
            self.state
                .push_message("system", "", text, None, false, false);
            self.save();
        }
    }

    /// Reads a member's options in the background (`--help`, plus an ACP
    /// probe for Gemini or `app-server` probe for ChatGPT) unless cached;
    /// `OptionsReady` reports back with `listing`. Returns whether discovery started.
    pub(super) fn discover_options(&mut self, member: &str, listing: Option<String>) -> bool {
        let Some(m) = self.state.members.get(member) else {
            return false;
        };
        let acp = m.kind == crate::config::MemberKind::Gemini;
        let is_chatgpt = m.kind == crate::config::MemberKind::Chatgpt;
        let command = m.command.clone();
        let argv = options::help_argv(m.kind, &command, acp);
        let need_flags = options::cached_flags(&argv).is_none();
        let need_session = acp && options::cached_session(&command).is_none();
        let need_codex = is_chatgpt && options::cached_codex_efforts(&command).is_none();
        if !need_flags && !need_session && !need_codex {
            return false;
        }
        let tx = self.bg_tx.clone();
        let channel = self.state.id.clone();
        let cwd = self.state.effective_cwd();
        let member = member.to_string();
        std::thread::spawn(move || {
            if need_flags {
                options::flags(&argv);
            }
            let error = if need_session {
                options::probe_acp_session(&command, &cwd).err()
            } else if need_codex {
                options::probe_codex_app_server(&command, &cwd).err()
            } else {
                None
            }
            .map(|e| format!("{e:#}"));
            let _ = tx.send((
                channel,
                RunnerEvent::OptionsReady {
                    member,
                    listing,
                    error,
                },
            ));
        });
        true
    }

    /// Discovers a member's native CLI slash commands (and Claude/ChatGPT models)
    /// in the background on demand, once per session.
    pub(super) fn discover_native_commands(&mut self, member: &str) -> bool {
        let Some(m) = self.state.members.get(member) else {
            return false;
        };
        let have_cmds = options::cached_native_commands(m.kind, &m.command).is_some();
        let have_models = m.kind == crate::config::MemberKind::Gemini
            || options::cached_models(m.kind, &m.command).is_some();
        if have_cmds && have_models {
            return false;
        }
        if !self.native_cmd_probed.insert(member.to_string()) {
            return false;
        }
        self.native_cmd_probing.insert(member.to_string());
        let kind = m.kind;
        let command = m.command.clone();
        let tx = self.bg_tx.clone();
        let channel = self.state.id.clone();
        let cwd = self.state.effective_cwd();
        let member = member.to_string();
        std::thread::spawn(move || {
            let error = match kind {
                crate::config::MemberKind::Gemini => {
                    options::probe_acp_session(&command, &cwd).err()
                }
                crate::config::MemberKind::Claude => {
                    options::probe_claude_commands(&command, &cwd).err()
                }
                crate::config::MemberKind::Chatgpt => {
                    options::probe_codex_app_server(&command, &cwd).err()
                }
            }
            .map(|e| format!("{e:#}"));
            let _ = tx.send((
                channel,
                RunnerEvent::OptionsReady {
                    member,
                    listing: None,
                    error,
                },
            ));
        });
        true
    }

    pub(super) fn run_slash(&mut self, cmdline: &str) {
        let mut parts = cmdline.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
        let arg = parts.next().unwrap_or("").trim();
        let result = match cmd.as_str() {
            "new" => {
                self.create_new_channel(arg);
                return;
            }
            "channels" | "ch" | "switch" => {
                self.switcher.open_fresh();
                return;
            }
            "sidebar" => {
                self.toggle_sidebar();
                return;
            }
            "rename" => {
                let tokens: Vec<&str> = arg.split_whitespace().collect();
                let res = match tokens.as_slice() {
                    [] => Err(anyhow::anyhow!("usage: /rename [channel] <new-name>")),
                    [new_name] => {
                        let cid = self.state.id.clone();
                        self.rename_channel_by_id(&cid, new_name)
                    }
                    [target, new_name, ..] => {
                        if let Some(cid) = self.resolve_channel_id(target) {
                            self.rename_channel_by_id(&cid, new_name)
                        } else {
                            Err(anyhow::anyhow!("no channel matching `{target}`"))
                        }
                    }
                };
                match res {
                    Ok(msg) => self.say(msg),
                    Err(e) => self.say(format!("{e:#}")),
                }
                return;
            }
            "done" | "archive" => {
                if self.open_order.len() == 1 && self.running.is_empty() {
                    self.leave_prompt = Some(LeavePrompt::DoneLastChannel);
                } else {
                    self.archive_active_channel();
                }
                return;
            }
            "dnd" => {
                self.toggle_dnd();
                return;
            }
            "detach" => {
                if self.daemon_mode {
                    self.detach = true;
                } else {
                    self.say("Not running in daemon mode (started with --no-daemon)");
                }
                return;
            }
            "steer" => {
                if arg.is_empty() {
                    let key = &self.keys.send_immediately_label;
                    self.say(if key.is_empty() {
                        "usage: /steer <message>".to_string()
                    } else {
                        format!("usage: /steer <message> (or press {key})")
                    });
                } else {
                    let tr = (self.focus == Focus::Thread)
                        .then_some(self.open_thread)
                        .flatten();
                    self.steer_user_message(arg, tr, false);
                }
                return;
            }
            "stop" => {
                let target = arg.trim().trim_start_matches('@');
                if target.is_empty() {
                    if self.running.len() >= 2 {
                        self.stop_picker = true;
                    } else if !self.running.is_empty() || !self.pending.is_empty() {
                        self.cancel_running();
                    } else {
                        self.say("No agents running");
                    }
                } else if target.eq_ignore_ascii_case("all") {
                    self.cancel_running();
                } else if !self.cancel_member(target) {
                    self.say(format!("@{target} is not running"));
                }
                return;
            }
            "add" => {
                let tokens: Vec<&str> = arg.split_whitespace().collect();
                if tokens.is_empty() {
                    Err(anyhow::anyhow!(
                        "usage: /add <claude|gemini|chatgpt> [--model M]  or  /add <name> [claude|gemini|chatgpt] [--model M]"
                    ))
                } else {
                    // If the first token is a provider name (`claude`, `gemini`, `chatgpt`),
                    // auto-pick a global scientist/mathematician handle!
                    let first_lc = tokens[0].to_ascii_lowercase();
                    let (name, mut kind, mut i) = match first_lc.as_str() {
                        "claude" => ("", MemberKind::Claude, 1),
                        "gemini" | "agy" => ("", MemberKind::Gemini, 1),
                        "chatgpt" | "codex" | "openai" => ("", MemberKind::Chatgpt, 1),
                        _ => (tokens[0], MemberKind::Claude, 1),
                    };
                    let mut model = String::new();
                    let mut parse_err = None;
                    while i < tokens.len() {
                        match tokens[i].to_ascii_lowercase().as_str() {
                            "claude" => {
                                kind = MemberKind::Claude;
                                i += 1;
                            }
                            "gemini" | "agy" => {
                                kind = MemberKind::Gemini;
                                i += 1;
                            }
                            "chatgpt" | "codex" | "openai" => {
                                kind = MemberKind::Chatgpt;
                                i += 1;
                            }
                            "--model" | "-m" => {
                                if let Some(v) = tokens.get(i + 1) {
                                    model = (*v).to_string();
                                    i += 2;
                                } else {
                                    parse_err = Some(anyhow::anyhow!("--model needs a value"));
                                    break;
                                }
                            }
                            other => {
                                parse_err =
                                    Some(anyhow::anyhow!("unexpected `/add` arg `{other}`"));
                                break;
                            }
                        }
                    }
                    match parse_err {
                        Some(e) => Err(e),
                        None => self.state.add_member(name, kind, model),
                    }
                }
            }
            "remove" | "rm" | "kick" => {
                let target = arg.trim().trim_start_matches('@');
                if !target.is_empty() && self.running.contains_key(target) {
                    self.cancel_member_with_tag(target, "[removed]");
                }
                self.state.remove_member(target)
            }
            "writer" | "baton" => {
                if arg.is_empty() {
                    Ok(format!("Current writer: {}", self.state.writer))
                } else {
                    self.state.set_writer(arg)
                }
            }
            "default" => {
                if arg.is_empty() {
                    Ok(format!(
                        "Default target: {} (use /default <name>|last|all)",
                        self.state.default_label()
                    ))
                } else {
                    self.state.set_default(arg)
                }
            }
            "hops" => {
                if arg.is_empty() {
                    let cur = self.state.max_auto_hops;
                    if cur == 0 {
                        Ok("Auto-handoff limit: 0 (always ask; use /hops <N|default>)".into())
                    } else if cur == 1 {
                        Ok("Auto-handoff limit: 1 hop (use /hops <N|default>)".into())
                    } else {
                        Ok(format!(
                            "Auto-handoff limit: {cur} hops (use /hops <N|default>)"
                        ))
                    }
                } else if arg.eq_ignore_ascii_case("default") {
                    let def = self.channel_cfg.max_auto_hops;
                    self.state.max_auto_hops = def;
                    Ok(format!("Auto-handoff limit → {def} (config default)"))
                } else {
                    match arg.trim().parse::<u8>() {
                        Ok(n) => {
                            self.state.max_auto_hops = n;
                            if n == 0 {
                                Ok("Auto-handoff limit → 0 (always ask)".into())
                            } else if n == 1 {
                                Ok("Auto-handoff limit → 1 hop".into())
                            } else {
                                Ok(format!("Auto-handoff limit → {n} hops"))
                            }
                        }
                        Err(_) => Err(anyhow::anyhow!(
                            "usage: /hops <0..=255|default> (got `{arg}`)"
                        )),
                    }
                }
            }
            "permissions" | "perm" => {
                if arg.is_empty() {
                    Ok(format!(
                        "Writer permissions: {} (use /permissions accept-edits|auto|yolo)",
                        self.state.permission_policy.as_str()
                    ))
                } else {
                    self.state.set_permissions(arg).map(|msg| {
                        let approved = self.apply_permission_policy(self.state.permission_policy);
                        if approved > 0 {
                            let plural = if approved == 1 { "" } else { "s" };
                            format!("{msg} · auto-approved {approved} pending prompt{plural}")
                        } else {
                            msg
                        }
                    })
                }
            }
            "model" => {
                if arg.is_empty() {
                    let list = self
                        .state
                        .members
                        .values()
                        .map(|m| {
                            let mdl = if m.model.is_empty() {
                                "default"
                            } else {
                                m.model.as_str()
                            };
                            format!("@{}: {mdl}", m.name)
                        })
                        .collect::<Vec<_>>()
                        .join(" · ");
                    Ok(format!(
                        "Models: {list} (usage: /model <member> <model|default>)"
                    ))
                } else {
                    let mut mp = arg.splitn(2, char::is_whitespace);
                    let who = mp.next().unwrap_or("").trim();
                    let mdl = mp.next().unwrap_or("").trim();
                    if mdl.is_empty() {
                        Err(anyhow::anyhow!("usage: /model <member> <model|default>"))
                    } else {
                        self.state.set_model(who, mdl)
                    }
                }
            }
            "opt" | "opts" | "options" => {
                let mut it = arg.splitn(3, char::is_whitespace);
                let who = it.next().unwrap_or("").trim().trim_start_matches('@');
                let key = it.next().unwrap_or("").trim();
                let value = it.next().unwrap_or("").trim();
                if who.is_empty() {
                    Ok(self.options_summary())
                } else if !self.state.members.contains_key(who) {
                    Err(anyhow::anyhow!("unknown member `{who}`"))
                } else if value.is_empty() {
                    self.show_options(who, key);
                    return;
                } else {
                    self.state.set_option(who, key, value)
                }
            }
            "effort" => {
                let tokens: Vec<&str> = arg.split_whitespace().collect();
                match tokens.as_slice() {
                    [] => {
                        self.open_effort_picker(None);
                        return;
                    }
                    [who] => {
                        let who = who.trim_start_matches('@');
                        if self.state.members.contains_key(who) {
                            self.open_effort_picker(Some(who));
                            return;
                        }
                        Err(anyhow::anyhow!("unknown member `{who}`"))
                    }
                    [who, level] => self.state.set_effort(who, level),
                    _ => Err(anyhow::anyhow!("usage: /effort [member] [level|default]")),
                }
            }
            "trace" | "thinking" | "tools" => {
                match arg.to_ascii_lowercase().as_str() {
                    "on" | "expand" | "expanded" | "full" => self.tools_expanded = true,
                    "off" | "collapse" | "compact" => self.tools_expanded = false,
                    _ => self.tools_expanded = !self.tools_expanded,
                }
                self.expanded_traces.clear();
                self.say(if self.tools_expanded {
                    "Trace (thinking & tools): full (Ctrl-O to collapse)"
                } else {
                    "Trace (thinking & tools): compact (Ctrl-O to expand)"
                });
                return;
            }
            "open" => {
                let target = arg.trim().trim_start_matches('@');
                let resolved = if target.is_empty() {
                    let defs = self.state.resolve_user_targets("");
                    if defs.len() == 1 {
                        Ok(defs[0].clone())
                    } else {
                        Err(anyhow::anyhow!("usage: /open <member> (e.g. /open gemini)"))
                    }
                } else if self.state.members.contains_key(target) {
                    Ok(target.to_string())
                } else {
                    Err(anyhow::anyhow!("unknown member `{target}`"))
                };
                match resolved {
                    Ok(name) => {
                        if self.running.contains_key(&name) {
                            self.say(format!(
                                "@{name} is still running — wait or press Esc before /open"
                            ));
                        } else {
                            self.pending_open = Some(name);
                        }
                    }
                    Err(e) => self.say(format!("{e:#}")),
                }
                return;
            }
            "threads" => {
                self.thread_switcher.open_fresh();
                return;
            }
            "thread" => {
                let n = arg.trim_start_matches('#');
                match n.parse::<u64>() {
                    Ok(n) => match self.state.thread_root_of(n) {
                        Ok(root) => {
                            self.open_thread = Some(root);
                            self.focus = Focus::Thread;
                            self.thread_scroll_up = 0;
                        }
                        Err(e) => self.say(format!("{e:#}")),
                    },
                    Err(_) => self.say("usage: /thread N (the N in “thread #N”)"),
                }
                return;
            }
            "post" => {
                if let Some(root) = self.open_thread {
                    self.post_thread_outcome(root);
                } else {
                    self.say("Open a thread first to post its latest answer");
                }
                return;
            }
            "help" => {
                self.help = !self.help;
                return;
            }
            "exit" | "close" => {
                if self.focus == Focus::Thread && self.open_thread.is_some() {
                    self.open_thread = None;
                    self.focus = Focus::Main;
                } else if self.open_order.len() > 1 {
                    self.archive_active_channel();
                } else if self.open_thread.is_some() {
                    self.open_thread = None;
                    self.focus = Focus::Main;
                } else {
                    self.leave_prompt = Some(LeavePrompt::QuitOrDetach);
                }
                return;
            }
            "quit" => {
                self.quit = true;
                return;
            }
            other => Err(anyhow::anyhow!(
                "unknown command `/{other}` — try /add, /remove, /writer, /default, /hops, /steer, /stop, /permissions, /model, /opt, /effort, /tools, /open, /thread, /help (or `//{other}` to send to the agent)"
            )),
        };
        match result {
            Ok(msg) => {
                self.state
                    .push_message("system", "", msg.clone(), None, false, false);
                self.save();
                self.say(msg);
            }
            Err(e) => self.say(format!("{e:#}")),
        }
    }
}
