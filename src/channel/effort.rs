//! The `/effort` picker: every agent's effort scale at once, set with the
//! keyboard or the mouse.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Fallback stop when a CLI doesn't report its own default effort level:
/// pass nothing and let the CLI decide.
pub(super) const EFFORT_DEFAULT: &str = "default";

/// What the picker knows about one agent's effort levels.
#[derive(Debug, PartialEq)]
pub(super) enum EffortScale {
    Loading,
    /// Levels the CLI advertises (prefixed with `default` only when the CLI's
    /// own default level isn't known).
    Levels(Vec<String>),
    /// Discovery finished without fixed levels; says why.
    Unavailable(String),
}

pub(super) struct EffortRow {
    pub(super) member: String,
    /// Explicit override set in this channel, if any.
    pub(super) saved_override: Option<String>,
    /// The CLI's own default/current level when known.
    pub(super) cli_default: Option<String>,
    pub(super) scale: EffortScale,
}

impl EffortRow {
    /// The stop representing the CLI default for this row.
    pub(super) fn default_level(&self) -> &str {
        self.cli_default.as_deref().unwrap_or(EFFORT_DEFAULT)
    }

    /// The currently active level shown as selected when the picker opens.
    pub(super) fn saved_level(&self) -> &str {
        self.saved_override
            .as_deref()
            .unwrap_or_else(|| self.default_level())
    }
}

#[derive(Default)]
pub(super) struct EffortPicker {
    pub(super) open: bool,
    pub(super) sel: usize,
    /// Levels moved to but not applied yet, by member.
    pub(super) picks: BTreeMap<String, String>,
    /// Members whose options are still being discovered.
    pub(super) pending: BTreeSet<String>,
    /// Discovery errors, by member.
    pub(super) errors: BTreeMap<String, String>,
    /// Click targets from the last draw: `(rect, row, member, level)`.
    pub(super) hits: Vec<(Rect, usize, String, String)>,
    pub(super) rect: Option<Rect>,
    pub(super) apply_hit: Option<Rect>,
    pub(super) cancel_hit: Option<Rect>,
}

impl EffortPicker {
    pub(super) fn discovered(&mut self, member: &str, error: Option<String>) {
        self.pending.remove(member);
        if let Some(e) = error {
            self.errors.insert(member.to_string(), e);
        }
    }

    fn pick<'a>(&'a self, row: &'a EffortRow) -> &'a str {
        self.picks
            .get(&row.member)
            .map(String::as_str)
            .unwrap_or_else(|| row.saved_level())
    }
}

impl ChannelApp {
    /// Opens the picker on `focus` (else the first agent), reading the
    /// levels of any agent whose options aren't cached yet.
    pub(super) fn open_effort_picker(&mut self, focus: Option<&str>) {
        let names: Vec<String> = self
            .state
            .active_members()
            .iter()
            .map(|m| m.name.clone())
            .collect();
        self.effort.picks.clear();
        self.effort.errors.clear();
        for name in &names {
            if !self.effort.pending.contains(name) && self.discover_options(name, None) {
                self.effort.pending.insert(name.clone());
            }
        }
        self.effort.sel = focus
            .and_then(|f| names.iter().position(|n| n == f))
            .unwrap_or(0);
        self.effort.open = true;
    }

    fn close_effort_picker(&mut self) {
        self.effort.open = false;
        self.effort.picks.clear();
        self.effort.hits.clear();
        self.effort.rect = None;
        self.effort.apply_hit = None;
        self.effort.cancel_hit = None;
    }

    pub(super) fn effort_rows(&self) -> Vec<EffortRow> {
        self.state
            .active_members()
            .into_iter()
            .map(|m| {
                let saved_override = options::effort_value(m.kind, &m.options).map(str::to_string);
                let mut cli_default = None;
                let scale = if self.effort.pending.contains(&m.name) {
                    EffortScale::Loading
                } else {
                    let why = || {
                        self.effort.errors.get(&m.name).cloned().unwrap_or_else(|| {
                            "its CLI advertises no effort levels; try /opt".into()
                        })
                    };
                    match options::effort_info(m.kind, &m.command, &m.model) {
                        Some(info) if !info.levels.is_empty() => {
                            let mut scale = if info.default.is_some() {
                                info.levels
                            } else {
                                let mut s = vec![EFFORT_DEFAULT.to_string()];
                                s.extend(info.levels);
                                s
                            };
                            cli_default = info.default;
                            // Keep a level set by hand or in config visible.
                            if let Some(ref saved) = saved_override
                                && !scale.contains(saved)
                            {
                                scale.push(saved.clone());
                            }
                            EffortScale::Levels(scale)
                        }
                        _ => EffortScale::Unavailable(why()),
                    }
                };
                EffortRow {
                    member: m.name.clone(),
                    saved_override,
                    cli_default,
                    scale,
                }
            })
            .collect()
    }

    pub(super) fn on_key_effort(&mut self, k: KeyEvent) {
        let rows = self.effort_rows();
        if rows.is_empty() {
            return self.close_effort_picker();
        }
        let n = rows.len();
        let sel = self.effort.sel.min(n - 1);
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('c') if ctrl => self.close_effort_picker(),
            KeyCode::Esc | KeyCode::Char('q') => self.close_effort_picker(),
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                self.effort.sel = (sel + n - 1) % n;
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.effort.sel = (sel + 1) % n;
            }
            KeyCode::Left | KeyCode::Char('h') => self.step_effort(&rows[sel], -1),
            KeyCode::Right | KeyCode::Char('l') => self.step_effort(&rows[sel], 1),
            KeyCode::Char('d' | '0') | KeyCode::Backspace => {
                if matches!(rows[sel].scale, EffortScale::Levels(_)) {
                    self.effort.picks.insert(
                        rows[sel].member.clone(),
                        rows[sel].default_level().to_string(),
                    );
                }
            }
            KeyCode::Enter => self.apply_effort_picks(&rows),
            _ => {}
        }
    }

    fn step_effort(&mut self, row: &EffortRow, delta: isize) {
        let EffortScale::Levels(scale) = &row.scale else {
            return;
        };
        let at = scale
            .iter()
            .position(|l| l == self.effort.pick(row))
            .unwrap_or(0);
        let to = at.saturating_add_signed(delta).min(scale.len() - 1);
        self.effort
            .picks
            .insert(row.member.clone(), scale[to].clone());
    }

    fn apply_effort_picks(&mut self, rows: &[EffortRow]) {
        let mut changes: Vec<(String, String)> = Vec::new();
        for r in rows {
            let Some(pick) = self.effort.picks.get(&r.member).map(String::as_str) else {
                continue;
            };
            let target_override = (pick != r.default_level()).then_some(pick);
            if target_override == r.saved_override.as_deref() {
                continue;
            }
            changes.push((
                r.member.clone(),
                target_override.unwrap_or(EFFORT_DEFAULT).to_string(),
            ));
        }
        self.close_effort_picker();
        if changes.is_empty() {
            return self.say("Effort unchanged");
        }
        let notes: Vec<String> = changes
            .iter()
            .map(
                |(member, level)| match self.state.set_effort(member, level) {
                    Ok(note) => note,
                    Err(e) => format!("@{member}: {e:#}"),
                },
            )
            .collect();
        self.save();
        self.say(notes.join(" · "));
    }

    /// A click on a level picks it; Apply/Cancel commit or close; clicking
    /// outside the prompt-docked panel closes it cleanly.
    pub(super) fn on_click_effort(&mut self, pos: Position) {
        if self.effort.apply_hit.is_some_and(|r| r.contains(pos)) {
            let rows = self.effort_rows();
            self.apply_effort_picks(&rows);
            return;
        }
        if self.effort.cancel_hit.is_some_and(|r| r.contains(pos)) {
            self.close_effort_picker();
            return;
        }
        if let Some((_, row, member, level)) = self
            .effort
            .hits
            .iter()
            .find(|(r, ..)| r.contains(pos))
            .cloned()
        {
            self.effort.sel = row;
            self.effort.picks.insert(member, level);
            return;
        }
        if self.effort.rect.is_some_and(|r| !r.contains(pos)) {
            self.close_effort_picker();
        }
    }

    pub(super) fn draw_effort_picker(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let rows = self.effort_rows();
        let sel = self.effort.sel.min(rows.len().saturating_sub(1));
        self.effort.sel = sel;
        self.effort.hits.clear();
        self.effort.apply_hit = None;
        self.effort.cancel_hit = None;

        // Dock directly above the prompt divider (right-aligned over the
        // `effort: … ▾` pill), matching the `Talk to` and `Mode` prompt panels.
        let w = 82u16.min(area.width.saturating_sub(2)).max(36);
        let h = (rows.len() as u16 + 4).min(area.height.saturating_sub(2));
        let anchor_right = if self.areas.main_input.width > 0 {
            self.areas.main_input.right()
        } else {
            area.right()
        };
        let anchor_y = if self.areas.main_input.y > area.y {
            self.areas.main_input.y
        } else {
            area.bottom().saturating_sub(1)
        };
        let rx = anchor_right
            .saturating_sub(w + 1)
            .max(area.x.saturating_add(1))
            .min(area.right().saturating_sub(w + 1));
        let ry = anchor_y.saturating_sub(h).max(area.y.saturating_add(1));
        let rect = Rect::new(rx, ry, w, h);
        self.effort.rect = Some(rect);
        f.render_widget(Clear, rect);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(Span::styled(
                " Effort · ↑↓ agent · ←→ level · d default · Enter apply · Esc cancel ",
                Style::default().fg(Color::Gray),
            ));
        let inner = block.inner(rect);
        f.render_widget(block, rect);

        let name_w = rows
            .iter()
            .map(|r| UnicodeWidthStr::width(r.member.as_str()) + 1)
            .max()
            .unwrap_or(0)
            .max(7);
        let buf = f.buffer_mut();
        for (i, row) in rows.iter().enumerate() {
            let y = inner.y + i as u16;
            if y >= inner.bottom().saturating_sub(1) {
                break;
            }
            let selected = i == sel;
            let color = member_color(&self.state, &row.member);
            let mut spans = vec![
                Span::styled(
                    if selected { "❯ " } else { "  " },
                    Style::default().fg(color),
                ),
                Span::styled(
                    format!("{:<name_w$} ", format!("@{}", row.member)),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
            ];
            let mut x = inner.x + 3 + name_w as u16;
            match &row.scale {
                EffortScale::Loading => spans.push(Span::styled(
                    "loading…",
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                )),
                EffortScale::Unavailable(why) => spans.push(Span::styled(
                    why.clone(),
                    Style::default().fg(Color::DarkGray),
                )),
                EffortScale::Levels(scale) => {
                    let pick = self.effort.pick(row).to_string();
                    for level in scale {
                        let label = format!(" {level} ");
                        let lw = UnicodeWidthStr::width(label.as_str()) as u16;
                        let style = if *level == pick {
                            let s = Style::default().fg(Color::Black).bg(color);
                            if selected {
                                s.add_modifier(Modifier::BOLD)
                            } else {
                                s
                            }
                        } else if selected {
                            Style::default().fg(Color::Gray)
                        } else {
                            Style::default().fg(Color::DarkGray)
                        };
                        if x + lw <= inner.right() {
                            self.effort.hits.push((
                                Rect::new(x, y, lw, 1),
                                i,
                                row.member.clone(),
                                level.clone(),
                            ));
                        }
                        x += lw;
                        spans.push(Span::styled(label, style));
                    }
                    if pick != row.saved_level() {
                        let tag = if row.cli_default.is_some() && pick == row.default_level() {
                            format!(" (default · was {})", row.saved_level())
                        } else {
                            format!(" (was {})", row.saved_level())
                        };
                        spans.push(Span::styled(tag, Style::default().fg(Color::DarkGray)));
                    } else if row.cli_default.is_some() && row.saved_override.is_none() {
                        spans.push(Span::styled(
                            " (default)",
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                }
            }
            Paragraph::new(Line::from(spans))
                .render_into(Rect::new(inner.x, y, inner.width, 1), buf);
        }
        let hint_y = inner.bottom().saturating_sub(1);
        if hint_y > inner.y {
            let apply_lbl = " Apply (Enter) ";
            let cancel_lbl = " Cancel (Esc) ";
            let aw = UnicodeWidthStr::width(apply_lbl) as u16;
            let cw = UnicodeWidthStr::width(cancel_lbl) as u16;
            let btns_w = aw + 1 + cw + 1;
            let left_w = inner.width.saturating_sub(btns_w);
            if left_w > 6 {
                Paragraph::new(Line::from(Span::styled(
                    truncate_chars("  Applies from each agent's next turn", left_w as usize),
                    Style::default().fg(Color::DarkGray),
                )))
                .render_into(Rect::new(inner.x, hint_y, left_w, 1), buf);
            }
            if inner.width >= btns_w {
                let ax = inner.right().saturating_sub(btns_w);
                let cx = ax + aw + 1;
                let arect = Rect::new(ax, hint_y, aw, 1);
                let crect = Rect::new(cx, hint_y, cw, 1);
                let a_hov = self.hover.is_some_and(|p| arect.contains(p));
                let c_hov = self.hover.is_some_and(|p| crect.contains(p));
                let ast = if a_hov {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                };
                let cst = if c_hov {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Gray).bg(Color::Indexed(236))
                };
                Paragraph::new(Line::from(Span::styled(apply_lbl, ast))).render_into(arect, buf);
                Paragraph::new(Line::from(Span::styled(cancel_lbl, cst))).render_into(crect, buf);
                self.effort.apply_hit = Some(arect);
                self.effort.cancel_hit = Some(crect);
            }
        }
    }
}
