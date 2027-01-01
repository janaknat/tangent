//! Asks once before any agent CLI starts in a folder.
//!
//! Agent CLIs load a folder's own settings, and Claude runs the hooks defined
//! there without asking when it isn't interactive. So nothing starts in a
//! folder (turns, option and command discovery, `/open`, git) until the user
//! has trusted it or a folder above it.

use super::*;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Default)]
pub(super) struct FolderTrust {
    /// Where choices are saved; `None` keeps them for this run only.
    path: Option<PathBuf>,
    folders: BTreeSet<PathBuf>,
    /// Tests start their fake agents without answering the card.
    #[cfg(test)]
    everywhere: bool,
}

impl FolderTrust {
    /// An unreadable file trusts nothing, so the worst case is asking again.
    pub(super) fn load(path: PathBuf) -> FolderTrust {
        let folders = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        FolderTrust {
            path: Some(path),
            folders,
            #[cfg(test)]
            everywhere: false,
        }
    }

    #[cfg(test)]
    pub(super) fn everywhere() -> FolderTrust {
        FolderTrust {
            everywhere: true,
            ..FolderTrust::default()
        }
    }

    pub(super) fn is_trusted(&self, folder: &str) -> bool {
        #[cfg(test)]
        if self.everywhere {
            return true;
        }
        let Ok(real) = Path::new(folder).canonicalize() else {
            return false;
        };
        self.folders.contains(&real)
            || real
                .ancestors()
                .skip(1)
                .any(|above| self.folders.contains(above) && !holds_everything(above))
    }

    fn trust(&mut self, folder: &str) -> Result<()> {
        let real = Path::new(folder)
            .canonicalize()
            .with_context(|| format!("finding {folder}"))?;
        self.folders.insert(real);
        match &self.path {
            Some(path) => {
                state::write_private_file(path, &serde_json::to_vec_pretty(&self.folders)?)
            }
            None => Ok(()),
        }
    }
}

/// Trusting `/` or the home folder covers only that folder, not every project
/// inside it.
fn holds_everything(folder: &Path) -> bool {
    folder.parent().is_none()
        || std::env::var_os("HOME")
            .and_then(|h| Path::new(&h).canonicalize().ok())
            .is_some_and(|home| home.starts_with(folder))
}

impl ChannelApp {
    pub(super) fn folder_trusted(&self) -> bool {
        self.trust.is_trusted(&self.state.effective_cwd())
    }

    /// Whether the card is waiting for an answer in the active channel.
    pub(super) fn trust_card_open(&self) -> bool {
        let cwd = self.state.effective_cwd();
        self.trust_declined.as_ref() != Some(&cwd) && !self.trust.is_trusted(&cwd)
    }

    /// For actions that start a program in the channel's folder: returns whether
    /// they may go ahead, and brings the card back if not.
    pub(super) fn require_trust(&mut self) -> bool {
        let ok = self.folder_trusted();
        if !ok {
            self.trust_declined = None;
        }
        ok
    }

    pub(super) fn answer_trust_card(&mut self, yes: bool) {
        let cwd = self.state.effective_cwd();
        if !yes {
            self.trust_declined = Some(cwd);
            self.say("Agents won't start here until you trust this folder");
            return;
        }
        match self.trust.trust(&cwd) {
            Ok(()) => self.say("Folder trusted"),
            Err(e) => self.say(format!("Couldn't save your choice: {e:#}")),
        }
        self.pump_all_queues();
    }

    /// Returns whether the card used the key. Shortcuts still work around it, so
    /// you can quit, detach or switch channels.
    pub(super) fn on_key_trust_card(&mut self, k: KeyEvent) -> bool {
        if self.prefix_armed
            || k.modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        match k.code {
            KeyCode::Char('y' | 'Y') => self.answer_trust_card(true),
            KeyCode::Char('n' | 'N') | KeyCode::Esc => self.answer_trust_card(false),
            _ => {}
        }
        true
    }

    pub(super) fn draw_trust_card(&mut self, f: &mut ratatui::Frame, area: Rect) {
        let w = 72u16
            .min(area.width.saturating_sub(2))
            .max(24)
            .min(area.width);
        let inner_w = w.saturating_sub(4) as usize;
        let text = Style::default().fg(Color::Gray);
        let mut lines = wrap_prompt_lines(
            &self.state.effective_cwd(),
            inner_w,
            " ",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );
        lines.push(Line::from(""));
        lines.extend(wrap_prompt_lines(
            "Agents load this folder's own settings and can run its hooks and scripts, \
             sometimes without asking. Only trust it if you know where its files came from.",
            inner_w,
            " ",
            text,
        ));
        lines.push(Line::from(""));
        let yes = " [y] Trust this folder ";
        let no = " [n] Not now ";
        lines.push(Line::from(vec![
            Span::styled(yes, Style::default().fg(Color::Green)),
            Span::raw(" "),
            Span::styled(no, Style::default().fg(Color::Red)),
        ]));
        let h = (lines.len() as u16 + 2).min(area.height);
        let rect = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        // Keep the choices visible even when the card doesn't fit.
        let keep = h.saturating_sub(2) as usize;
        if lines.len() > keep && keep > 0 {
            let choices = lines.pop().unwrap_or_default();
            lines.truncate(keep - 1);
            lines.push(choices);
        }
        let row = rect.y + lines.len() as u16;
        let yes_w = UnicodeWidthStr::width(yes) as u16;
        self.trust_hits = vec![
            (Rect::new(rect.x + 1, row, yes_w, 1), true),
            (
                Rect::new(
                    rect.x + 2 + yes_w,
                    row,
                    UnicodeWidthStr::width(no) as u16,
                    1,
                ),
                false,
            ),
        ];
        f.render_widget(Clear, rect);
        f.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Yellow))
                    .title(" Trust this folder? "),
            ),
            rect,
        );
    }
}
