//! Resolved `[channel.keys]` bindings and key matching.

use super::*;

pub(super) struct ResolvedChannelKeys {
    pub(super) prefix: Option<ChannelKeySpec>,
    pub(super) prefix_label: String,
    pub(super) next_channel: Option<ChannelKeySpec>,
    pub(super) next_channel_label: String,
    pub(super) prev_channel: Option<ChannelKeySpec>,
    pub(super) prev_channel_label: String,
    pub(super) last_channel: Option<ChannelKeySpec>,
    pub(super) last_channel_label: String,
    pub(super) channels: Option<ChannelKeySpec>,
    pub(super) channels_label: String,
    pub(super) threads: Option<ChannelKeySpec>,
    pub(super) threads_label: String,
    pub(super) cycle_mode: Option<ChannelKeySpec>,
    pub(super) cycle_mode_label: String,
    pub(super) send_immediately: Option<ChannelKeySpec>,
    pub(super) send_immediately_label: String,
    pub(super) tangerine: Option<ChannelKeySpec>,
    /// Ctrl-Space also opens Tangerine in the `ctrl` preset, unless Tangerine
    /// is unbound or another action claims Ctrl-Space.
    pub(super) tangerine_alias: Option<ChannelKeySpec>,
    /// Every Tangerine key for help/footer, e.g. `Ctrl-T / Ctrl-Space`.
    pub(super) tangerine_label: String,
    /// Compact form for the HUD toast, e.g. `Ctrl-T/Space`.
    pub(super) tangerine_hint: String,
    pub(super) trace: Option<ChannelKeySpec>,
    pub(super) trace_label: String,
}

impl ResolvedChannelKeys {
    pub(super) fn from_config(cfg: &ChannelKeys) -> Self {
        let parse = |s: &str| parse_channel_key(s).ok().flatten();
        let ctrl_space = Some(ChannelKeySpec {
            base: ChannelKeyBase::Space,
            ctrl: true,
            alt: false,
            shift: false,
        });
        let ctrl_space_taken = [
            &cfg.prefix,
            &cfg.next_channel,
            &cfg.prev_channel,
            &cfg.last_channel,
            &cfg.channels,
            &cfg.threads,
            &cfg.cycle_mode,
            &cfg.send_immediately,
            &cfg.tangerine,
            &cfg.trace,
        ]
        .iter()
        .any(|b| parse(b) == ctrl_space);
        let tangerine_alias =
            (cfg.preset == KeyPreset::Ctrl && parse(&cfg.tangerine).is_some() && !ctrl_space_taken)
                .then_some(ctrl_space)
                .flatten();
        let primary = channel_key_label(&cfg.tangerine);
        let (tangerine_label, tangerine_hint) = if tangerine_alias.is_some() {
            (
                format!("{primary} / Ctrl-Space"),
                format!("{primary}/Space"),
            )
        } else if primary.is_empty() {
            let pfx = channel_key_label(&cfg.prefix);
            let pfx = if pfx.is_empty() {
                "C-\\".to_string()
            } else {
                pfx
            };
            (String::new(), format!("{pfx} a"))
        } else {
            (primary.clone(), primary)
        };
        ResolvedChannelKeys {
            prefix: parse(&cfg.prefix),
            prefix_label: channel_key_label(&cfg.prefix),
            next_channel: parse(&cfg.next_channel),
            next_channel_label: channel_key_label(&cfg.next_channel),
            prev_channel: parse(&cfg.prev_channel),
            prev_channel_label: channel_key_label(&cfg.prev_channel),
            last_channel: parse(&cfg.last_channel),
            last_channel_label: channel_key_label(&cfg.last_channel),
            channels: parse(&cfg.channels),
            channels_label: channel_key_label(&cfg.channels),
            threads: parse(&cfg.threads),
            threads_label: channel_key_label(&cfg.threads),
            cycle_mode: parse(&cfg.cycle_mode),
            cycle_mode_label: channel_key_label(&cfg.cycle_mode),
            send_immediately: parse(&cfg.send_immediately),
            send_immediately_label: channel_key_label(&cfg.send_immediately),
            tangerine: parse(&cfg.tangerine),
            tangerine_alias,
            tangerine_label,
            tangerine_hint,
            trace: parse(&cfg.trace),
            trace_label: channel_key_label(&cfg.trace),
        }
    }

    pub(super) fn is_tangerine(&self, k: KeyEvent) -> bool {
        key_matches(self.tangerine, k) || key_matches(self.tangerine_alias, k)
    }
}

pub(super) fn key_matches(spec: Option<ChannelKeySpec>, k: KeyEvent) -> bool {
    let Some(s) = spec else {
        return false;
    };
    // Terminal encoding normalizations:
    // - Ctrl-Space arrives as KeyCode::Null in many terminals.
    if s.base == ChannelKeyBase::Space && s.ctrl && !s.alt && !s.shift && k.code == KeyCode::Null {
        return true;
    }
    // - Ctrl-\ can arrive as KeyCode::Char('4') + CONTROL in some terminals.
    if s.base == ChannelKeyBase::Char('\\')
        && s.ctrl
        && !s.alt
        && !s.shift
        && k.modifiers.contains(KeyModifiers::CONTROL)
        && !k.modifiers.contains(KeyModifiers::ALT)
        && matches!(k.code, KeyCode::Char('\\') | KeyCode::Char('4'))
    {
        return true;
    }
    // - Ctrl-^ arrives as KeyCode::Char('6') + CONTROL (0x1E) outside the
    //   kitty keyboard protocol.
    if s.base == ChannelKeyBase::Char('^')
        && s.ctrl
        && !s.alt
        && k.modifiers.contains(KeyModifiers::CONTROL)
        && !k.modifiers.contains(KeyModifiers::ALT)
        && matches!(k.code, KeyCode::Char('^') | KeyCode::Char('6'))
    {
        return true;
    }
    // - Shift-Tab arrives as KeyCode::BackTab (with or without SHIFT flag).
    if s.base == ChannelKeyBase::BackTab && !s.ctrl && !s.alt {
        return k.code == KeyCode::BackTab
            && !k.modifiers.contains(KeyModifiers::CONTROL)
            && !k.modifiers.contains(KeyModifiers::ALT);
    }

    let got_ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let got_alt = k.modifiers.contains(KeyModifiers::ALT);
    if s.ctrl != got_ctrl || s.alt != got_alt {
        return false;
    }

    match s.base {
        ChannelKeyBase::Char(c) => {
            if let KeyCode::Char(kc) = k.code {
                if s.ctrl || s.alt {
                    kc.to_ascii_lowercase() == c
                        && (!s.shift || k.modifiers.contains(KeyModifiers::SHIFT))
                } else {
                    kc == c
                }
            } else {
                false
            }
        }
        ChannelKeyBase::Enter => {
            k.code == KeyCode::Enter && s.shift == k.modifiers.contains(KeyModifiers::SHIFT)
        }
        ChannelKeyBase::Tab => {
            k.code == KeyCode::Tab && s.shift == k.modifiers.contains(KeyModifiers::SHIFT)
        }
        ChannelKeyBase::BackTab => k.code == KeyCode::BackTab,
        ChannelKeyBase::Space => {
            k.code == KeyCode::Char(' ') && s.shift == k.modifiers.contains(KeyModifiers::SHIFT)
        }
        ChannelKeyBase::Esc => k.code == KeyCode::Esc,
        ChannelKeyBase::PageUp => k.code == KeyCode::PageUp,
        ChannelKeyBase::PageDown => k.code == KeyCode::PageDown,
        ChannelKeyBase::Up => k.code == KeyCode::Up,
        ChannelKeyBase::Down => k.code == KeyCode::Down,
        ChannelKeyBase::Left => k.code == KeyCode::Left,
        ChannelKeyBase::Right => k.code == KeyCode::Right,
        ChannelKeyBase::Backspace => k.code == KeyCode::Backspace,
        ChannelKeyBase::Delete => k.code == KeyCode::Delete,
        ChannelKeyBase::Home => k.code == KeyCode::Home,
        ChannelKeyBase::End => k.code == KeyCode::End,
    }
}
