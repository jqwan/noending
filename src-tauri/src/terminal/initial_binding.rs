//! Fast path for a new embedded session. Never infer identity from a title,
//! elapsed time, activity state, or the text originally passed to the CLI.
use super::{TerminalRecord, TerminalRegistry, TerminalSummary};
use crate::{domain::Session, storage::Db};

impl TerminalRecord {
    pub(super) fn awaiting_identity(&self, expected: &TerminalSummary, native: &str) -> bool {
        self.summary.agent == expected.agent
            && self.summary.identity_revision == expected.identity_revision
            && self.root_native_session_id.as_deref() == Some(native)
            && self.summary.session_id.is_none()
    }

    fn reservation(&self, expected: &TerminalSummary, native: &str) -> Option<String> {
        if !self.summary.live
            || !self.awaiting_identity(expected, native)
            || self.observed_inputs.is_empty()
        {
            return None;
        }
        Some(self.pending_session.as_ref()?.id.clone())
    }
}

impl TerminalRegistry {
    #[cfg(any(windows, target_os = "macos"))]
    pub(super) fn register_first_input(
        &self,
        db: &Db,
        expected: &TerminalSummary,
        native: &str,
    ) -> Option<(Session, bool)> {
        // Serialize with identity changes and close. Drop both record locks
        // before the filesystem and database checks. A missing file can be
        // retried on the next hook, ingestion completion or MCP invocation.
        let _identity = self.identity_mutations.lock().ok()?;
        let (id, proof) = {
            let records = self.records.lock().ok()?;
            let record = records.get(&expected.terminal_id)?.lock().ok()?;
            let id = record.reservation(expected, native)?;
            #[cfg(target_os = "macos")]
            let proof = record.launch_identity.as_ref()?.initial_admission()?;
            #[cfg(windows)]
            let proof = record.windows_binding.as_ref()?.upgrade()?;
            (id, proof)
        };
        #[cfg(target_os = "macos")]
        let (project, cwd, source) = {
            let (proof, store) = &proof;
            if proof.native_id != native || proof.agent != expected.agent {
                return None;
            }
            // Pi can report an assigned path before its header is written.
            store.verify_initial(proof)?;
            (
                proof.project.as_str(),
                proof.cwd.as_path(),
                proof.source.clone(),
            )
        };
        #[cfg(windows)]
        let (project, cwd, source) = proof.initial_source(native)?;
        let cwd = crate::workspace::normalize_path(cwd.to_str()?)?;
        if crate::workspace::path_identity_of(expected.cwd.as_deref()?)?
            != crate::workspace::path_identity(&cwd)
        {
            return None;
        }
        let session = db
            .register_terminal_session(
                &id,
                expected.agent,
                native,
                project,
                &cwd,
                source.to_str()?,
                &expected.created_at,
            )
            .ok()??;
        // A concurrent discovery winner already owns the real ID. Reuse it
        // after the same admission checks in finish_native_binding.
        let inserted = session.id == id;
        Some((session, inserted))
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub(super) fn register_first_input(
        &self,
        _: &Db,
        _: &TerminalSummary,
        _: &str,
    ) -> Option<(Session, bool)> {
        None
    }
}
