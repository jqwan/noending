//! Workspace — the physical side of the model.
//!
//! ```text
//! Filesystem path
//!     ↓ identity::normalize_path        (pure, deterministic)
//! WorkspacePath  ← identity::path_identity
//!     ↓ resolver observation (Git evidence)
//! Project        (app-managed; users may only rename)
//! ```
//!
//! and, on the user-intent side:
//!
//! ```text
//! Workstream → workstream_projects → Project
//! Session    → workspace_path_id                          → Project
//! ```
//!
//! ## Layering
//!
//! * [`identity`]   — pure path/name functions. Main-owned; the only place a
//!   path string becomes an identity. No second implementation allowed.
//! * [`home`]       — NoEnding Home: bootstrap pointer, reserved paths, default
//!   workspace. Never touches Project.
//! * [`resolver`]   — observation only: canonicalize + Git detection + worktree
//!   listing. Produces `WorkspaceObservation`, never writes.
//! * [`project`]    — `ensure_workspace_path` and every Project-ownership rule
//!   (auto-create, upgrade, merge, reassign, explicit deletion).
//! * [`workstream`] — explicit task/project memberships and archive state.
//! * [`session`]    — Session→WorkspacePath attachment.
//!
//! ## Rules this layer must never break
//!
//! * Losing `.git` changes `WorkspacePath.git_state` and nothing else — not the
//!   path's Project, not the Project's `git_id`.
//! * Discovering a worktree adds a `WorkspacePath`, never a task association.
//! * A Home-level Git repository is not evidence. Registered archives own
//!   their descendants. Storage paths otherwise have ordinary project identities.
//! * Git detection runs *after* the database opens, in Workspace Reconcile —
//!   never inside schema initialization, and never while holding the DB mutex.

pub(crate) mod archive_git;
pub(crate) mod archive_paths;
pub(crate) mod dispatch;
pub mod files;
pub mod home;
pub(crate) mod ideas;
pub mod identity;
pub(crate) mod item_worktrees;
pub(crate) mod linked_tasks;
pub mod probe;
pub mod project;
pub mod resolver;
pub mod session;
pub(crate) mod task_development;
pub(crate) mod task_flow;
pub(crate) mod task_progress;
pub(crate) mod task_space;
pub(crate) mod vault;
pub mod wiring;
pub mod workstream;
pub(crate) mod worktree_git;

pub use identity::{
    auto_project_name, basename, expand_tilde, home_dir, is_within, normalize_path,
    normalize_path_with, path_identity, path_identity_of, path_identity_with, path_key,
    NormalizeOpts, PathStyle,
};

/// The seam that turns a raw path string (a Session cwd, a user-chosen working
/// directory) into an existing [`domain::WorkspacePath`] id, creating the row —
/// and, through Project policy, its Project — when it is new.
///
/// It exists so the callers (Session discovery, Workstream path commands) can be
/// written and tested without depending on which of them owns Git detection.
/// `workspace::project` is the only permitted implementation; callers take
/// `&dyn` and stay independently testable with a scripted stand-in.
///
/// Contract:
/// * `Ok(None)` means "this string resolves to no path" (empty, or relative with
///   no base). Callers must then leave `workspace_path_id` NULL — never guess.
/// * A reserved app path under NoEnding Home and a Home-level repository are not
///   WorkspacePaths; they also yield `Ok(None)`.
/// * Implementations write through the caller's connection so an atomic Sync run
///   commits or rolls back as one.
pub trait WorkspaceAttaching {
    fn ensure_path(
        &self,
        conn: &rusqlite::Connection,
        raw_path: &str,
    ) -> crate::error::Result<Option<String>>;
}
