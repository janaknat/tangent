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
        if !self.require_trust() {
            return false;
        }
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
        if !self.require_trust() {
            return false;
        }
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
            "view" => {
                self.run_view_command(arg);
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
            "copy" => {
                self.run_copy_command(arg);
                return;
            }
            "doctor" => {
                self.spawn_doctor_report();
                return;
            }
            "usage" => {
                let force = arg.trim().eq_ignore_ascii_case("refresh");
                self.open_usage_modal(force);
                return;
            }
            "diff" if !self.require_trust() => return,
            "diff" => {
                let report = self.build_git_diff_report(arg);
                self.state
                    .push_message("system", "", report, None, false, false);
                self.save();
                self.say("Posted git diff summary");
                return;
            }
            "review" => {
                self.run_review_command(arg);
                return;
            }
            "assign" => {
                self.run_assign_command(arg);
                return;
            }
            "pin" => {
                self.run_pin_command(arg);
                return;
            }
            "pins" => {
                let listing = self.state.format_pins();
                self.state
                    .push_message("system", "", listing, None, false, false);
                self.save();
                return;
            }
            "unpin" => {
                let id_str = arg.trim().trim_start_matches('#');
                match id_str.parse::<u64>() {
                    Ok(id) => match self.state.unpin(id) {
                        Ok(item) => {
                            let msg = format!(
                                "Unpinned #{}: {}",
                                item.id,
                                crate::util::quote(&item.text, 60)
                            );
                            self.state
                                .push_message("system", "", msg.clone(), None, false, false);
                            self.save();
                            self.say(msg);
                        }
                        Err(e) => self.say(format!("{e:#}")),
                    },
                    Err(_) => self.say("usage: /unpin <id> (run /pins to list)"),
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
                let mut fresh = false;
                let mut positional: Vec<&str> = Vec::new();
                let mut model = String::new();
                let mut parse_err = None;
                let mut i = 0;
                while i < tokens.len() {
                    match tokens[i].to_ascii_lowercase().as_str() {
                        "--fresh" => {
                            fresh = true;
                            i += 1;
                        }
                        "--model" | "-m" => {
                            if let Some(v) = tokens.get(i + 1)
                                && !v.starts_with('-')
                            {
                                model = (*v).to_string();
                                i += 2;
                            } else {
                                parse_err = Some(anyhow::anyhow!("--model needs a value"));
                                break;
                            }
                        }
                        other if other.starts_with('-') => {
                            parse_err =
                                Some(anyhow::anyhow!("unexpected `/add` arg `{}`", tokens[i]));
                            break;
                        }
                        _ => {
                            positional.push(tokens[i]);
                            i += 1;
                        }
                    }
                }
                if let Some(e) = parse_err {
                    Err(e)
                } else if positional.is_empty() {
                    Err(anyhow::anyhow!(
                        "usage: /add [--fresh] <claude|gemini|chatgpt> [--model M]  or  /add [--fresh] <name> [claude|gemini|chatgpt] [--model M]"
                    ))
                } else {
                    // If a single positional token is a provider name (`claude`,
                    // `gemini`, `chatgpt`), auto-pick a global scientist handle;
                    // with `<name> <provider>`, keep `<name>` verbatim.
                    let first_lc = positional[0].to_ascii_lowercase();
                    let (name, mut kind, mut pi) = if positional.len() == 1 {
                        match first_lc.as_str() {
                            "claude" => ("", MemberKind::Claude, 1),
                            "gemini" | "agy" => ("", MemberKind::Gemini, 1),
                            "chatgpt" | "codex" | "openai" => ("", MemberKind::Chatgpt, 1),
                            _ => (positional[0], MemberKind::Claude, 1),
                        }
                    } else {
                        (positional[0], MemberKind::Claude, 1)
                    };
                    while pi < positional.len() {
                        match positional[pi].to_ascii_lowercase().as_str() {
                            "claude" => {
                                kind = MemberKind::Claude;
                                pi += 1;
                            }
                            "gemini" | "agy" => {
                                kind = MemberKind::Gemini;
                                pi += 1;
                            }
                            "chatgpt" | "codex" | "openai" => {
                                kind = MemberKind::Chatgpt;
                                pi += 1;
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
                        None => {
                            let busy_err = if fresh && !name.is_empty() {
                                let norm = name.trim().trim_start_matches('@').to_ascii_lowercase();
                                let is_busy = self.running.contains_key(&norm)
                                    || self.pending.iter().any(|p| p.member == norm)
                                    || self
                                        .state
                                        .queued_inputs
                                        .iter()
                                        .any(|q| q.targets.iter().any(|t| t == &norm));
                                is_busy.then(|| {
                                    anyhow::anyhow!(
                                        "@{norm} is currently running or has queued messages — stop it (Esc) before resetting with --fresh"
                                    )
                                })
                            } else {
                                None
                            };
                            match busy_err {
                                Some(e) => Err(e),
                                None => self.state.add_member_with_opts(name, kind, model, fresh),
                            }
                        }
                    }
                }
            }
            "remove" | "rm" | "kick" => {
                let target = arg.trim().trim_start_matches('@');
                if !target.is_empty() && self.running.contains_key(target) {
                    self.cancel_member_with_tag(target, "[removed]");
                }
                let res = self.state.remove_member(target);
                if res.is_ok() {
                    if let Some(pos) = self.agent_panes.iter().position(
                        |p| matches!(&p.filter, PaneFilter::Member(m) if m.eq_ignore_ascii_case(target)),
                    ) {
                        self.close_agent_pane(pos);
                    }
                    if let Some(saved) = self.last_agent_view.as_mut() {
                        saved.panes.retain(
                            |p| !matches!(&p.filter, PaneFilter::Member(m) if m.eq_ignore_ascii_case(target)),
                        );
                        if saved.panes.len() < 2 {
                            self.last_agent_view = None;
                        }
                    }
                }
                res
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
                        "Writer permissions: {} · {} always-allowed (use /permissions accept-edits|auto|yolo|yolo-all|reset)",
                        self.state.permission_policy.as_str(),
                        self.always_allowed.len()
                    ))
                } else if arg == "reset" {
                    Ok(match self.always_allowed.clear() {
                        0 => "No always-allowed actions to forget in this channel".into(),
                        n => format!(
                            "Forgot {n} always-allowed action{}; agents will ask again",
                            if n == 1 { "" } else { "s" }
                        ),
                    })
                } else {
                    self.state.set_permissions(arg).map(|msg| {
                        let policy = self.state.permission_policy;
                        let approved = self.apply_permission_policy(policy);
                        let mut out = if approved > 0 {
                            let plural = if approved == 1 { "" } else { "s" };
                            format!("{msg} · auto-approved {approved} pending prompt{plural}")
                        } else {
                            msg
                        };
                        if let Some(warn) = self.bypass_downgrade_warning(policy) {
                            out.push_str(&format!(" · {warn}"));
                        }
                        out
                    })
                }
            }
            "model" => {
                if arg.is_empty() {
                    let list = self
                        .state
                        .active_members()
                        .into_iter()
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
            "trace" | "thinking" => {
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
                    Ok(_) if !self.require_trust() => {}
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
                let n = arg.trim_start_matches('#');
                if n.is_empty() {
                    self.thread_switcher.open_fresh();
                    return;
                }
                match n.parse::<u64>() {
                    Ok(n) => match self.state.thread_root_of(n) {
                        Ok(root) => {
                            self.open_thread_pane(root);
                        }
                        Err(e) => self.say(format!("{e:#}")),
                    },
                    Err(_) => self.say("usage: /threads [N] (the N in “thread #N”)"),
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
                "unknown command `/{other}` — try /add, /remove, /writer, /default, /hops, /steer, /stop, /permissions, /model, /opt, /effort, /trace, /open, /copy, /doctor, /threads, /help (or `//{other}` to send to the agent)"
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

    pub(super) fn run_copy_command(&mut self, arg: &str) {
        let mut msg_id: Option<u64> = None;
        let mut code_only = false;
        for tok in arg.split_whitespace() {
            if tok.eq_ignore_ascii_case("code") {
                code_only = true;
            } else if tok.eq_ignore_ascii_case("last") {
                msg_id = None;
            } else if let Ok(id) = tok.trim_start_matches('#').parse::<u64>() {
                msg_id = Some(id);
            } else {
                self.say("usage: /copy [id|last] [code]");
                return;
            }
        }
        let target = if let Some(id) = msg_id {
            self.state.get_msg(id)
        } else if self.focus == Focus::Thread
            && let Some(root) = self.open_thread
        {
            self.state
                .messages
                .iter()
                .rev()
                .find(|m| {
                    m.thread_root == Some(root)
                        && m.author != "system"
                        && m.author != "you"
                        && !m.text.trim().is_empty()
                })
                .or_else(|| {
                    self.state
                        .messages
                        .iter()
                        .rev()
                        .find(|m| m.thread_root == Some(root) && !m.text.trim().is_empty())
                })
        } else {
            self.state
                .messages
                .iter()
                .rev()
                .find(|m| {
                    m.thread_root.is_none()
                        && m.author != "system"
                        && m.author != "you"
                        && !m.text.trim().is_empty()
                })
                .or_else(|| {
                    self.state
                        .messages
                        .iter()
                        .rev()
                        .find(|m| m.author != "system" && !m.text.trim().is_empty())
                })
        };
        let Some(m) = target else {
            self.say("No message found to copy");
            return;
        };
        let (payload, kind_label) = if code_only {
            match extract_last_fenced_code_block(&m.text) {
                Some(block) => (block, "code block from "),
                None => {
                    self.say(format!("Message #{} has no fenced code block", m.id));
                    return;
                }
            }
        } else {
            (m.text.clone(), "")
        };
        self.pending_raw_ansi
            .push(crate::util::osc52_copy(&payload));
        let lines = payload.lines().count();
        let chars = payload.chars().count();
        let tmux_note = if std::env::var_os("TMUX").is_some() {
            " (tmux requires `set -g set-clipboard on`)"
        } else {
            ""
        };
        self.say(format!(
            "Copied {kind_label}#{} ({lines} line{}, {chars} chars) via OSC 52{tmux_note}",
            m.id,
            if lines == 1 { "" } else { "s" }
        ));
    }

    pub(super) fn spawn_doctor_report(&mut self) {
        let members: Vec<(String, MemberKind, String, &'static str)> = self
            .state
            .members
            .values()
            .map(|m| {
                let bin = m.command.first().cloned().unwrap_or_default();
                let role = if !m.enabled {
                    "disabled"
                } else if self.state.can_write(&m.name) {
                    "writer"
                } else {
                    "read-only"
                };
                (m.name.clone(), m.kind, bin, role)
            })
            .collect();
        let daemon_mode = self.daemon_mode;
        let cid = self.state.id.clone();
        let tx = self.bg_tx.clone();
        self.say("Running /doctor…");
        std::thread::spawn(move || {
            let report = build_doctor_report_from(&members, daemon_mode);
            let _ = tx.send((cid, RunnerEvent::Notice { text: report }));
        });
    }

    #[cfg(test)]
    pub(super) fn build_doctor_report(&self) -> String {
        let members: Vec<(String, MemberKind, String, &'static str)> = self
            .state
            .members
            .values()
            .map(|m| {
                let bin = m.command.first().cloned().unwrap_or_default();
                let role = if !m.enabled {
                    "disabled"
                } else if self.state.can_write(&m.name) {
                    "writer"
                } else {
                    "read-only"
                };
                (m.name.clone(), m.kind, bin, role)
            })
            .collect();
        build_doctor_report_from(&members, self.daemon_mode)
    }

    pub(super) fn run_pin_command(&mut self, arg: &str) {
        let trimmed = arg.trim();
        let res = if trimmed.is_empty() {
            let latest = self
                .state
                .messages
                .iter()
                .rev()
                .find(|m| m.author != "system" && !m.text.trim().is_empty())
                .map(|m| (m.id, m.author.clone(), m.text.clone()));
            match latest {
                Some((id, author, text)) => self.state.pin_text(&author, &text, Some(id)),
                None => Err(anyhow::anyhow!("no message to pin yet")),
            }
        } else if let Some(rest) = trimmed.strip_prefix('#')
            && let Ok(msg_id) = rest.trim().parse::<u64>()
        {
            match self.state.get_msg(msg_id) {
                Some(m) => {
                    let author = m.author.clone();
                    let text = m.text.clone();
                    self.state.pin_text(&author, &text, Some(msg_id))
                }
                None => Err(anyhow::anyhow!("no message #{msg_id}")),
            }
        } else if let Ok(msg_id) = trimmed.parse::<u64>()
            && let Some(m) = self.state.get_msg(msg_id)
        {
            let author = m.author.clone();
            let text = m.text.clone();
            self.state.pin_text(&author, &text, Some(msg_id))
        } else {
            self.state.pin_text("you", trimmed, None)
        };
        match res {
            Ok(item) => {
                let msg = format!(
                    "Pinned #{}: {}",
                    item.id,
                    crate::util::quote(&item.text, 72)
                );
                self.state
                    .push_message("system", "", msg.clone(), None, false, false);
                self.save();
                self.say(msg);
            }
            Err(e) => self.say(format!("{e:#}")),
        }
    }

    pub(super) fn build_git_diff_report(&self, arg: &str) -> String {
        let cwd = self.state.effective_cwd();
        let base = arg.trim();
        let status = run_git_capture(&cwd, &["status", "--short"]).unwrap_or_default();
        let diff_stat = if base.is_empty() {
            let unstaged = run_git_capture(&cwd, &["diff", "--stat"]).unwrap_or_default();
            let staged = run_git_capture(&cwd, &["diff", "--cached", "--stat"]).unwrap_or_default();
            match (staged.trim().is_empty(), unstaged.trim().is_empty()) {
                (false, false) => format!("Staged:\n{staged}\nUnstaged:\n{unstaged}"),
                (false, true) => format!("Staged:\n{staged}"),
                (true, false) => unstaged,
                (true, true) => String::new(),
            }
        } else {
            run_git_capture(&cwd, &["diff", "--stat", base]).unwrap_or_default()
        };
        if status.trim().is_empty() && diff_stat.trim().is_empty() {
            return if base.is_empty() {
                "Working tree is clean (no uncommitted changes).".into()
            } else {
                format!("No diff against `{base}`.")
            };
        }
        let mut out = Vec::new();
        if !status.trim().is_empty() && base.is_empty() {
            out.push(format!("Git status:\n{}", status.trim_end()));
        }
        if !diff_stat.trim().is_empty() {
            out.push(format!("Diff stat:\n{}", diff_stat.trim_end()));
        }
        out.join("\n\n")
    }

    pub(super) fn run_review_command(&mut self, arg: &str) {
        if !self.require_trust() {
            return;
        }
        let reviewers: Vec<String> = self
            .state
            .active_members()
            .into_iter()
            .filter(|m| !self.state.can_write(&m.name))
            .map(|m| m.name.clone())
            .collect();
        if reviewers.is_empty() {
            self.say("No read-only reviewers active (use /add to add a reviewer)");
            return;
        }
        let cwd = self.state.effective_cwd();
        let (diff_label, stat, patch) = capture_review_diff(&cwd);
        let focus = arg.trim();
        let mentions = reviewers
            .iter()
            .map(|r| format!("@{r}"))
            .collect::<Vec<_>>()
            .join(" ");
        let mut body = format!("{mentions} Please independently review {diff_label}.");
        if !focus.is_empty() {
            body.push_str(&format!("\nFocus: {focus}"));
        }
        if !stat.is_empty() {
            body.push_str(&format!("\n\n```\n{stat}\n```"));
        }
        if !patch.is_empty() {
            body.push_str(&format!("\n\n```diff\n{patch}\n```"));
        }
        let msg_id = self.state.push_message("you", "", body, None, false, false);
        self.state.set_msg_targets(msg_id, reviewers.clone());
        self.state.mark_read();
        let synthesizer = self
            .state
            .members
            .get(&self.state.writer)
            .filter(|m| m.enabled)
            .map(|m| m.name.clone());
        let bid = self.state.alloc_barrier_id();
        self.state.barriers.push(CoordinationBarrier {
            id: bid,
            label: "Review".into(),
            synthesizer: synthesizer.clone(),
            expected: reviewers.clone(),
            completed: Vec::new(),
            failed: Vec::new(),
            auto_hops: 0,
            thread_root: None,
            synthesis_note: Some(
                "All reviewers finished — please consolidate the findings and propose fixes."
                    .into(),
            ),
        });
        for r in &reviewers {
            push_pending_coalesced(
                &self.state,
                &mut self.pending,
                PendingTurn {
                    member: r.clone(),
                    thread_root: None,
                    up_to_msg_id: msg_id,
                    auto_hops: 0,
                    also_main: false,
                    barrier_id: Some(bid),
                },
            );
        }
        self.save();
        self.pump_all_queues();
        let synth_note = synthesizer
            .map(|w| format!(" → @{w} will consolidate"))
            .unwrap_or_default();
        self.say(format!("Review started: {mentions}{synth_note}"));
    }

    pub(super) fn run_assign_command(&mut self, arg: &str) {
        let active_names: Vec<String> = self
            .state
            .active_members()
            .into_iter()
            .map(|m| m.name.clone())
            .collect();
        let active_refs: Vec<&str> = active_names.iter().map(String::as_str).collect();
        let assignments = match parse_assignments_for_members(arg, &active_refs) {
            Ok(a) if !a.is_empty() => a,
            Ok(_) => {
                if !arg.trim().is_empty() && self.main_input.text.is_empty() {
                    self.main_input.insert_str(&format!("/assign {arg}"));
                }
                self.say("usage: /assign claude: <task>; chatgpt: <task>  (or multi-line)");
                return;
            }
            Err(err) => {
                if !arg.trim().is_empty() && self.main_input.text.is_empty() {
                    self.main_input.insert_str(&format!("/assign {arg}"));
                }
                self.say(err);
                return;
            }
        };
        let mut valid: Vec<(String, String)> = Vec::new();
        for (raw_target, task) in assignments {
            let target = raw_target
                .trim()
                .trim_start_matches('@')
                .to_ascii_lowercase();
            let resolved = self
                .state
                .active_members()
                .into_iter()
                .find(|m| m.name.eq_ignore_ascii_case(&target))
                .map(|m| m.name.clone());
            let Some(name) = resolved else {
                if self.main_input.text.is_empty() {
                    self.main_input.insert_str(&format!("/assign {arg}"));
                }
                self.say(format!("unknown active member `@{target}` in /assign"));
                return;
            };
            valid.push((name, task));
        }
        let mut lines = vec!["Assigned tasks:".to_string()];
        let mut unique_targets: Vec<String> = Vec::new();
        for (name, task) in &valid {
            lines.push(format!("- @{name}: {task}"));
            if !unique_targets.contains(name) {
                unique_targets.push(name.clone());
            }
        }
        let msg_id = self
            .state
            .push_message("you", "", lines.join("\n"), None, false, false);
        self.state.set_msg_targets(msg_id, unique_targets.clone());
        self.state.mark_read();
        let synthesizer = if unique_targets.len() >= 2
            && !unique_targets.contains(&self.state.writer)
            && self
                .state
                .members
                .get(&self.state.writer)
                .is_some_and(|m| m.enabled)
        {
            Some(self.state.writer.clone())
        } else {
            None
        };
        let barrier_id = if unique_targets.len() >= 2 {
            let bid = self.state.alloc_barrier_id();
            self.state.barriers.push(CoordinationBarrier {
                id: bid,
                label: "Assign".into(),
                synthesizer: synthesizer.clone(),
                expected: unique_targets.clone(),
                completed: Vec::new(),
                failed: Vec::new(),
                auto_hops: 0,
                thread_root: None,
                synthesis_note: Some(
                    "All assigned tasks finished — please summarize the combined results.".into(),
                ),
            });
            Some(bid)
        } else {
            None
        };
        for name in &unique_targets {
            push_pending_coalesced(
                &self.state,
                &mut self.pending,
                PendingTurn {
                    member: name.clone(),
                    thread_root: None,
                    up_to_msg_id: msg_id,
                    auto_hops: 0,
                    also_main: false,
                    barrier_id,
                },
            );
        }
        self.save();
        self.pump_all_queues();
        let who = unique_targets
            .iter()
            .map(|m| format!("@{m}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.say(format!("Assigned tasks to {who}"));
    }
}

fn run_git_capture(cwd: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.args(args).stdin(std::process::Stdio::null());
    if !cwd.trim().is_empty() {
        cmd.current_dir(cwd);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn is_sensitive_untracked_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let file = std::path::Path::new(&lower)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower);
    file == ".env"
        || file.starts_with(".env.")
        || file.ends_with(".pem")
        || file.ends_with(".key")
        || file.ends_with(".p12")
        || file.ends_with(".pfx")
        || file.ends_with(".kdbx")
        || file.starts_with("id_rsa")
        || file.starts_with("id_ed25519")
        || file.contains("secret")
        || file.contains("credential")
}

fn format_byte_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn capture_review_diff(cwd: &str) -> (String, String, String) {
    const MAX_DIFF_CHARS: usize = 12_000;
    let mut stat = run_git_capture(cwd, &["diff", "HEAD", "--stat"]).unwrap_or_default();
    let raw = run_git_capture(cwd, &["diff", "HEAD"]).unwrap_or_default();
    let untracked =
        run_git_capture(cwd, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    let untracked_files: Vec<&str> = untracked
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !untracked_files.is_empty() {
        let mut new_stat = Vec::new();
        let base_dir = if cwd.trim().is_empty() {
            PathBuf::from(".")
        } else {
            PathBuf::from(cwd)
        };
        // List untracked files safely via symlink_metadata without reading
        // contents into memory (avoids secret exfiltration, symlink traversal
        // outside the repo, and blocking the UI on large binaries).
        for rel in &untracked_files {
            let full = base_dir.join(rel);
            let Ok(meta) = std::fs::symlink_metadata(&full) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                new_stat.push(format!(" {rel} (untracked symlink — skipped)"));
            } else if !meta.is_file() {
                continue;
            } else if is_sensitive_untracked_path(rel) {
                new_stat.push(format!(" {rel} (untracked — omitted, possible secret)"));
            } else {
                new_stat.push(format!(
                    " {rel} (untracked file, {}; inspect locally if relevant)",
                    format_byte_size(meta.len())
                ));
            }
        }
        if !new_stat.is_empty() {
            if !stat.trim().is_empty() {
                stat.push('\n');
            }
            stat.push_str(&new_stat.join("\n"));
        }
    }
    let (label, stat, raw, hint_cmd) = if !raw.trim().is_empty() || !untracked_files.is_empty() {
        (
            "the current uncommitted changes".to_string(),
            stat,
            raw,
            "git diff HEAD",
        )
    } else {
        let last_stat =
            run_git_capture(cwd, &["show", "--stat", "--format=%h %s", "HEAD"]).unwrap_or_default();
        let last_diff = run_git_capture(cwd, &["diff", "HEAD~1..HEAD"]).unwrap_or_default();
        (
            "the latest commit (HEAD)".to_string(),
            last_stat,
            last_diff,
            "git show HEAD",
        )
    };
    let stat_trim = stat.trim().to_string();
    let patch = if raw.chars().count() > MAX_DIFF_CHARS {
        let head: String = raw.chars().take(MAX_DIFF_CHARS).collect();
        format!(
            "{head}\n… (diff truncated at {MAX_DIFF_CHARS} chars; run `{hint_cmd}` for full patch)"
        )
    } else {
        raw.trim().to_string()
    };
    (label, stat_trim, patch)
}

fn split_assignment_head<'a>(s: &'a str, active_members: &[&str]) -> Option<(&'a str, &'a str)> {
    let (left, right) = s.split_once(':')?;
    // Ignore URL schemes like `http://...` or `https://...`.
    if right.starts_with("//") {
        return None;
    }
    let trimmed_left = left.trim();
    let stripped_bullet = trimmed_left.trim_start_matches('-').trim();
    let had_bullet = stripped_bullet.len() != trimmed_left.len();
    let explicit_at = stripped_bullet.starts_with('@');
    let bare = stripped_bullet.strip_prefix('@').unwrap_or(stripped_bullet);
    if bare.is_empty() || !bare.chars().all(is_handle_char) {
        return None;
    }
    if !active_members.is_empty() {
        let is_member = active_members.iter().any(|m| m.eq_ignore_ascii_case(bare));
        // Only treat `<word>:` as a target when it names an active member or
        // starts with an explicit `@` (and never treat `- note:` bullets as targets).
        if !explicit_at && (!is_member || had_bullet) {
            return None;
        }
    } else if had_bullet && !explicit_at {
        return None;
    }
    Some((stripped_bullet, right.trim()))
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn parse_assignments(arg: &str) -> Vec<(String, String)> {
    parse_assignments_for_members(arg, &[]).unwrap_or_default()
}

pub(super) fn parse_assignments_for_members(
    arg: &str,
    active_members: &[&str],
) -> std::result::Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    if arg.contains('\n') {
        for line in arg.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                if let Some((_, cur_task)) = out.last_mut()
                    && !cur_task.is_empty()
                {
                    cur_task.push('\n');
                }
                continue;
            }
            if let Some((member, task)) = split_assignment_head(trimmed, active_members) {
                if let Some((_, prev_task)) = out.last_mut() {
                    *prev_task = prev_task.trim_end_matches('\n').to_string();
                }
                out.push((member.to_string(), task.to_string()));
            } else if let Some((_, cur_task)) = out.last_mut() {
                if cur_task.is_empty() {
                    cur_task.push_str(line.trim_end());
                } else {
                    cur_task.push('\n');
                    cur_task.push_str(line.trim_end());
                }
            } else {
                return Err(format!(
                    "unexpected text `{}` before first `<member>:` in /assign",
                    crate::util::quote(trimmed, 40)
                ));
            }
        }
        if let Some((_, prev_task)) = out.last_mut() {
            *prev_task = prev_task.trim_end_matches('\n').to_string();
        }
    } else {
        for seg in arg.split(';') {
            let trimmed = seg.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((member, task)) = split_assignment_head(trimmed, active_members) {
                out.push((member.to_string(), task.to_string()));
            } else if let Some((_, cur_task)) = out.last_mut() {
                if cur_task.is_empty() {
                    cur_task.push_str(trimmed);
                } else {
                    cur_task.push_str("; ");
                    cur_task.push_str(trimmed);
                }
            } else {
                return Err(format!(
                    "unexpected text `{}` before first `<member>:` in /assign",
                    crate::util::quote(trimmed, 40)
                ));
            }
        }
    }
    for (member, task) in &out {
        if task.trim().is_empty() {
            return Err(format!("missing task for `{member}` in /assign"));
        }
    }
    Ok(out)
}

pub(super) fn extract_last_fenced_code_block(text: &str) -> Option<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut open_fence: Option<(char, usize)> = None;
    let mut cur = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some((fch, flen)) = open_fence {
            let run = trimmed.chars().take_while(|&c| c == fch).count();
            if run >= flen && trimmed[run..].trim().is_empty() {
                open_fence = None;
                blocks.push(cur.join("\n"));
                cur.clear();
            } else {
                cur.push(line);
            }
        } else if let Some(first) = trimmed.chars().next()
            && (first == '`' || first == '~')
        {
            let run = trimmed.chars().take_while(|&c| c == first).count();
            if run >= 3 {
                open_fence = Some((first, run));
                cur.clear();
            }
        }
    }
    blocks.pop()
}

fn build_doctor_report_from(
    members: &[(String, MemberKind, String, &'static str)],
    daemon_mode: bool,
) -> String {
    let mut lines = vec!["Tangent Doctor".to_string()];
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for (name, kind, bin, role) in members {
        let found = resolve_bin_on_path(bin);
        match found {
            Some(path) => {
                let ver = probe_cli_version(&path);
                let auth = probe_cli_auth_hint(*kind, home.as_deref());
                let ver_str = ver.map(|v| format!(" · {v}")).unwrap_or_default();
                let auth_str = auth.map(|a| format!(" · {a}")).unwrap_or_default();
                lines.push(format!(
                    "  ✓ @{name} ({role}): {}{ver_str}{auth_str}",
                    path.display()
                ));
            }
            None => {
                let hint = match kind {
                    MemberKind::Claude => "install Claude Code (`claude`)",
                    MemberKind::Gemini => "install Antigravity CLI (`agy`)",
                    MemberKind::Chatgpt => "install Codex CLI (`codex`)",
                };
                lines.push(format!(
                    "  ✗ @{name} ({role}): `{bin}` not found on PATH ({hint})"
                ));
            }
        }
    }
    let git_ok = resolve_bin_on_path("git").is_some();
    lines.push(format!(
        "  {} git: {}",
        if git_ok { "✓" } else { "✗" },
        if git_ok {
            "available"
        } else {
            "not found on PATH (needed for --worktree and /diff)"
        }
    ));
    let mode = if daemon_mode {
        "daemon (detachable)"
    } else {
        "foreground (--no-daemon)"
    };
    let state_path = crate::util::state_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(unknown)".into());
    lines.push(format!("  • mode: {mode} · state: {state_path}"));
    lines.join("\n")
}

fn resolve_bin_on_path(bin: &str) -> Option<PathBuf> {
    if bin.is_empty() {
        return None;
    }
    let p = PathBuf::from(bin);
    if p.components().count() > 1 {
        return p.is_file().then_some(p);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn probe_cli_version(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let mut child = Command::new(path)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Some("timed out (>2s)".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => return None,
        }
    }
    let mut raw = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut raw);
    }
    if raw.trim().is_empty()
        && let Some(mut err) = child.stderr.take()
    {
        let _ = err.read_to_string(&mut raw);
    }
    raw.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| crate::util::quote(l, 48))
}

fn probe_cli_auth_hint(kind: MemberKind, home: Option<&std::path::Path>) -> Option<&'static str> {
    let env_set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    match kind {
        MemberKind::Claude => {
            if env_set("ANTHROPIC_API_KEY") {
                Some("ANTHROPIC_API_KEY set")
            } else if home.is_some_and(|h| h.join(".claude").exists()) {
                Some("~/.claude present")
            } else {
                Some("no ~/.claude found — run `claude` to sign in")
            }
        }
        MemberKind::Gemini => {
            if env_set("GEMINI_API_KEY") || env_set("GOOGLE_API_KEY") {
                Some("API key set")
            } else if home.is_some_and(|h| {
                h.join(".gemini").exists() || h.join(".config/antigravity").exists()
            }) {
                Some("~/.gemini present")
            } else {
                Some("no ~/.gemini found — run `agy` to sign in")
            }
        }
        MemberKind::Chatgpt => {
            if env_set("OPENAI_API_KEY") {
                Some("OPENAI_API_KEY set")
            } else if home.is_some_and(|h| h.join(".codex/auth.json").exists()) {
                Some("~/.codex/auth.json present")
            } else {
                Some("no ~/.codex/auth.json — run `codex login`")
            }
        }
    }
}
