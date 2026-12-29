//! Multi-channel HUD primitives: Tangerine background-blocker dispatch
//! items, attention priority ranking, fuzzy channel switcher state, and
//! git-worktree helpers.

use crate::channel::runner::{PermissionDecision, PermissionRequest, QuestionRequest};
use anyhow::{Context, Result, bail};
use ratatui::layout::Rect;
use std::path::{Path, PathBuf};
use std::process::Command;

/// High-priority background-channel blocker surfaced via Tangerine's non-blocking
/// peripheral toast and focusable home-row HUD modal.
pub enum DispatchKind {
    Permission(PermissionRequest),
    Question(QuestionRequest),
    Error { member: String, summary: String },
}

pub struct DispatchItem {
    pub id: u64,
    pub channel_id: String,
    pub channel_name: String,
    pub kind: DispatchKind,
    pub snoozed: bool,
}

impl DispatchItem {
    pub fn member(&self) -> &str {
        match &self.kind {
            DispatchKind::Permission(r) => &r.member,
            DispatchKind::Question(q) => &q.member,
            DispatchKind::Error { member, .. } => member,
        }
    }

    pub fn headline(&self) -> String {
        match &self.kind {
            DispatchKind::Permission(r) => {
                if r.summary.is_empty() {
                    r.tool_name.clone()
                } else {
                    format!("{}({})", r.tool_name, r.summary)
                }
            }
            DispatchKind::Question(q) => match q.questions.first() {
                Some(first) if q.questions.len() > 1 => {
                    format!("({} questions) {}", q.questions.len(), first.question)
                }
                Some(first) => first.question.clone(),
                None => "Question".into(),
            },
            DispatchKind::Error { summary, .. } => summary.clone(),
        }
    }

    pub fn reason(&self) -> &str {
        match &self.kind {
            DispatchKind::Permission(r) => &r.reason,
            DispatchKind::Question(_) | DispatchKind::Error { .. } => "",
        }
    }

    pub fn can_always(&self) -> bool {
        match &self.kind {
            DispatchKind::Permission(r) => r.can_always,
            DispatchKind::Question(_) | DispatchKind::Error { .. } => false,
        }
    }

    pub fn is_permission(&self) -> bool {
        matches!(self.kind, DispatchKind::Permission(_))
    }

    pub fn is_read_only_permission(&self) -> bool {
        matches!(&self.kind, DispatchKind::Permission(r) if !r.can_write)
    }

    pub fn is_question(&self) -> bool {
        matches!(self.kind, DispatchKind::Question(_))
    }

    pub fn question(&self) -> Option<&QuestionRequest> {
        match &self.kind {
            DispatchKind::Question(q) => Some(q),
            _ => None,
        }
    }

    pub fn label(&self) -> &'static str {
        match &self.kind {
            DispatchKind::Permission(_) => "asks permission",
            DispatchKind::Question(_) => "asks a question",
            DispatchKind::Error { .. } => "hit an error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchClick {
    Decision(PermissionDecision),
    ToggleInspect,
    AnswerOption(usize),
    AnswerOther,
    AnswerSubmit,
    FocusModal,
    Jump,
    Snooze,
    Dismiss,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedEntry {
    pub id: String,
    pub name: String,
    pub dir: String,
}

#[derive(Default)]
pub struct ChannelSwitcher {
    pub open: bool,
    pub searching: bool,
    pub query: String,
    pub cursor: usize,
    pub sel: usize,
    pub renaming: Option<String>,
    pub rename_buf: String,
    pub hits: Vec<(Rect, String)>,
    /// Archived channels loaded once when the switcher opens, so scrolling and
    /// typing never re-read every channel JSON from disk.
    pub archived_cache: Option<Vec<ArchivedEntry>>,
    #[cfg(test)]
    pub archived_loads: usize,
}

impl ChannelSwitcher {
    pub fn open_fresh(&mut self) {
        self.open = true;
        self.searching = false;
        self.query.clear();
        self.cursor = 0;
        self.sel = 0;
        self.renaming = None;
        self.rename_buf.clear();
        self.hits.clear();
        self.archived_cache = None;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.searching = false;
        self.query.clear();
        self.cursor = 0;
        self.sel = 0;
        self.renaming = None;
        self.rename_buf.clear();
        self.hits.clear();
        self.archived_cache = None;
    }
}

#[derive(Default)]
pub struct ThreadSwitcher {
    pub open: bool,
    pub searching: bool,
    pub query: String,
    pub sel: usize,
    pub hits: Vec<(Rect, u64)>,
}

impl ThreadSwitcher {
    pub fn open_fresh(&mut self) {
        self.open = true;
        self.searching = false;
        self.query.clear();
        self.sel = 0;
        self.hits.clear();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.searching = false;
        self.query.clear();
        self.sel = 0;
        self.hits.clear();
    }
}

/// Priority score for attention-driven channel jumps (`C-\ j`): lower is higher
/// priority (`?` blocked > `⚠` interrupted/error > `•` unread > `⠋` running > idle).
pub fn attention_rank(
    has_blocker: bool,
    interrupted: bool,
    has_unread: bool,
    is_running: bool,
) -> u8 {
    if has_blocker {
        0
    } else if interrupted {
        1
    } else if has_unread {
        2
    } else if is_running {
        3
    } else {
        4
    }
}

pub fn canonical_cwd_str(cwd: &str) -> String {
    let p = if cwd.trim().is_empty() {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(cwd)
    };
    std::fs::canonicalize(&p)
        .unwrap_or(p)
        .to_string_lossy()
        .into_owned()
}

pub fn short_dir_name(cwd: &str) -> String {
    let p = Path::new(cwd);
    p.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(".")
        .to_string()
}

/// Creates a dedicated git worktree under `<repo>/.tangent-worktrees/<slug>` on
/// branch `tangent/<slug>` so a new channel can write in parallel without
/// colliding with another channel on the main tree.
pub fn create_git_worktree(base_cwd: &str, name: &str) -> Result<(PathBuf, String)> {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let slug = if slug.is_empty() {
        format!(
            "wt-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() % 100_000)
                .unwrap_or(1)
        )
    } else {
        slug
    };
    let base = if base_cwd.trim().is_empty() {
        std::env::current_dir().context("reading current directory")?
    } else {
        PathBuf::from(base_cwd)
    };
    let top_out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&base)
        .output()
        .context("running `git rev-parse --show-toplevel`")?;
    if !top_out.status.success() {
        bail!("--worktree requires a git repository with at least one commit");
    }
    let repo_root = PathBuf::from(String::from_utf8_lossy(&top_out.stdout).trim());
    let wt_dir = repo_root.join(".tangent-worktrees").join(&slug);
    let branch = format!("tangent/{slug}");
    if let Some(parent) = wt_dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let out = Command::new("git")
        .args([
            "worktree",
            "add",
            "-b",
            &branch,
            wt_dir.to_string_lossy().as_ref(),
        ])
        .current_dir(&repo_root)
        .output()
        .context("running `git worktree add`")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("git worktree add failed: {}", stderr.trim());
    }
    let canonical = std::fs::canonicalize(&wt_dir).unwrap_or(wt_dir);
    Ok((canonical, branch))
}
