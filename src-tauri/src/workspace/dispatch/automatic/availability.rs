//! Device-local cooldowns. Runtime failures never become session exclusions or
//! task-wide bans; absent identities cannot stand in for every model/provider.
use crate::{domain::AgentTool, error::Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Fault {
    Limit,
    Auth,
    Network,
}

/// Hooks carry only the final outcome. Only the pinned Codex client can
/// supply a provider deadline, never an arbitrary hook payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Observation {
    Success,
    Failure(Fault),
    #[serde(skip)]
    LimitUntil(i64),
}

// Only the registry supplies a launch identity. Never deserialize it from a hook.
pub(crate) struct RuntimeEvent<'a> {
    pub(super) observation: Observation,
    pub(super) native: Option<&'a str>,
    pub(super) launch: Option<&'a str>,
    pub(super) turn: Option<&'a str>,
}

impl<'a> RuntimeEvent<'a> {
    pub(crate) fn for_turn(mut self, observed: Option<&'a str>) -> Self {
        self.turn = observed;
        self
    }
}

impl Observation {
    pub(crate) fn with_launch<'a>(
        self,
        native: Option<&'a str>,
        key: Option<&'a str>,
    ) -> RuntimeEvent<'a> {
        RuntimeEvent {
            observation: self,
            native,
            launch: key,
            turn: None,
        }
    }

    pub(super) fn apply(self, c: &Connection, key: &str) -> Result<()> {
        match self {
            Self::LimitUntil(at) => record_with_reset(c, key, Fault::Limit, Some(at)),
            Self::Failure(fault) => record(c, key, fault),
            Self::Success => clear(c, key),
        }
    }
}

impl From<Option<Fault>> for RuntimeEvent<'_> {
    fn from(value: Option<Fault>) -> Self {
        value
            .map_or(Observation::Success, Observation::Failure)
            .with_launch(None, None)
    }
}

/// A different terminal's assignment or a pending order must never be
/// bypassed via the standalone path, even on the same native session.
pub(super) fn standalone(c: &Connection, session: &str, native: &str, key: &str) -> Result<bool> {
    let Some(identity) = Key::parse(key) else {
        return Ok(false);
    };
    if identity.provider.is_empty() && !identity.tracks_model() {
        return Ok(false);
    }
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND root_native_session_id=?2
         AND agent_tool=?3 AND archived_at IS NULL
         AND NOT EXISTS(SELECT 1 FROM dispatches WHERE active=1 AND target_session_id=?1))",
        params![session, native, identity.tool],
        |r| r.get(0),
    )?)
}

/// Shared by launch-intent capture and the automatic scheduler. Encode each
/// optional field independently so custom provider/model IDs cannot alias.
pub(crate) fn key(tool: AgentTool, provider: Option<&str>, model: Option<&str>) -> String {
    let encode = |value: Option<&str>| {
        url::form_urlencoded::byte_serialize(value.unwrap_or_default().trim().as_bytes())
            .collect::<String>()
    };
    format!("{}:{}:{}", tool.as_str(), encode(provider), encode(model))
}

struct Key<'a> {
    tool: &'a str,
    provider: &'a str,
    model: &'a str,
}
impl<'a> Key<'a> {
    fn parse(raw: &'a str) -> Option<Self> {
        let mut parts = raw.split(':');
        let key = Self {
            tool: parts.next()?,
            provider: parts.next()?,
            model: parts.next()?,
        };
        (parts.next().is_none() && AgentTool::parse(key.tool).is_some()).then_some(key)
    }

    // AGY's shared quota and verified terminal feedback use the same
    // default launch key. Never transfer that evidence to a named model.
    fn tracks_model(&self) -> bool {
        !self.model.is_empty()
            || (self.tool == AgentTool::Antigravity.as_str() && self.provider.is_empty())
    }

    fn subject(&self, raw: &str, fault: Fault) -> Option<String> {
        match fault {
            Fault::Limit => self.tracks_model().then(|| raw.to_owned()),
            Fault::Auth if self.model.is_empty() && self.tracks_model() => {
                Some(format!("availability:auth:{raw}"))
            }
            Fault::Auth => (!self.provider.is_empty()).then(|| {
                format!(
                    "availability:auth:{}",
                    serde_json::json!([self.tool, self.provider])
                )
            }),
            Fault::Network => Some(format!("availability:network:{raw}")),
        }
    }
}

pub(crate) fn record(c: &Connection, key: &str, fault: Fault) -> Result<()> {
    record_with_reset(c, key, fault, None)
}

fn record_with_reset(c: &Connection, key: &str, fault: Fault, reset: Option<i64>) -> Result<()> {
    let Some(subject) = Key::parse(key).and_then(|parsed| parsed.subject(key, fault)) else {
        return Ok(());
    };
    let seconds = match fault {
        Fault::Limit | Fault::Auth => 300,
        Fault::Network => 30,
    };
    // Accept Unix seconds only. Do not turn malformed millisecond values
    // into cooldowns lasting millennia. A fallback must not erase a known reset.
    let reset = reset.filter(|&at| fault == Fault::Limit && at <= 253_402_300_799);
    c.execute(
        "INSERT INTO dispatch_exclusions(scope,kind,subject,expires)
         VALUES('','model',?1,CASE WHEN ?3>unixepoch() THEN ?3 ELSE unixepoch()+?2 END)
         ON CONFLICT(scope,kind,subject) DO UPDATE SET expires=excluded.expires
         WHERE ?4 OR ?3>unixepoch() OR expires<=unixepoch()",
        params![subject, seconds, reset, fault != Fault::Limit],
    )?;
    Ok(())
}

pub(crate) fn blocked(c: &Connection, key: &str) -> Result<Option<Fault>> {
    let Some(parsed) = Key::parse(key) else {
        return Ok(None);
    };
    for fault in [Fault::Auth, Fault::Limit, Fault::Network] {
        let Some(subject) = parsed.subject(key, fault) else {
            continue;
        };
        if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM dispatch_exclusions
            WHERE scope='' AND kind='model' AND subject=?1 AND expires>unixepoch())",
            [subject],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(Some(fault));
        }
    }
    Ok(None)
}

/// A confirmed success resolves this model and its known provider's auth;
/// success on a sibling model does not clear another model's rate limit.
pub(crate) fn clear(c: &Connection, key: &str) -> Result<()> {
    let Some(parsed) = Key::parse(key) else {
        return Ok(());
    };
    for fault in [Fault::Auth, Fault::Limit, Fault::Network] {
        if let Some(subject) = parsed.subject(key, fault) {
            c.execute(
                "DELETE FROM dispatch_exclusions WHERE scope='' AND kind='model' AND subject=?1",
                [subject],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::dispatch;

    #[test]
    fn encoded_keys_preserve_custom_provider_and_model_boundaries() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let a = key(AgentTool::Codex, Some("team:region"), Some("model"));
        let b = key(AgentTool::Codex, Some("team"), Some("region:model"));
        assert_ne!(a, b);
        assert_eq!(key(AgentTool::Codex, None, None), "codex::");
        assert_eq!(key(AgentTool::Codex, Some("  "), Some("  ")), "codex::");
        record(&db.write(), &a, Fault::Auth).unwrap();
        assert_eq!(blocked(&db.read(), &a).unwrap(), Some(Fault::Auth));
        assert_eq!(blocked(&db.read(), &b).unwrap(), None);
        let sibling = key(AgentTool::Codex, Some("team:region"), Some("other:model"));
        assert_eq!(blocked(&db.read(), &sibling).unwrap(), Some(Fault::Auth));
    }

    #[test]
    fn faults_stay_with_their_model_or_provider_and_success_preserves_other_limits() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let c = db.write();
        let key = "codex:provider-a:model-one";
        let sibling = "codex:provider-a:model-two";
        record(&c, key, Fault::Limit).unwrap();
        assert_eq!(blocked(&c, key).unwrap(), Some(Fault::Limit));
        for other in [
            sibling,
            "codex:provider-b:model-one",
            "pi:provider-a:model-one",
        ] {
            assert_eq!(blocked(&c, other).unwrap(), None);
        }
        record(&c, key, Fault::Auth).unwrap();
        assert_eq!(blocked(&c, key).unwrap(), Some(Fault::Auth));
        assert_eq!(blocked(&c, sibling).unwrap(), Some(Fault::Auth));
        assert_eq!(blocked(&c, "codex:provider-b:model-one").unwrap(), None);
        assert_eq!(blocked(&c, "pi:provider-a:model-one").unwrap(), None);
        clear(&c, sibling).unwrap();
        assert_eq!(blocked(&c, sibling).unwrap(), None);
        assert_eq!(blocked(&c, key).unwrap(), Some(Fault::Limit));
        clear(&c, key).unwrap();
        assert_eq!(blocked(&c, key).unwrap(), None);
    }

    #[test]
    fn unknown_models_and_providers_never_expand_a_cooldown() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let c = db.write();
        assert!(standalone(&c, "x", "nx", "codex:p:m").unwrap());
        for (native, launch) in [("stale", "codex:p:m"), ("nx", "pi:p:m"), ("nx", "codex::")] {
            assert!(!standalone(&c, "x", native, launch).unwrap());
        }
        record(&c, "codex:provider-a:", Fault::Limit).unwrap();
        record(&c, "codex::model-one", Fault::Auth).unwrap();
        for invalid in ["", "codex:model", "codex:provider:with:colon:model"] {
            for fault in [Fault::Limit, Fault::Auth, Fault::Network] {
                record(&c, invalid, fault).unwrap();
            }
            assert_eq!(blocked(&c, invalid).unwrap(), None);
        }
        assert_eq!(blocked(&c, "codex:provider-a:").unwrap(), None);
        assert_eq!(blocked(&c, "codex::model-one").unwrap(), None);
        record(&c, "codex::", Fault::Network).unwrap();
        assert_eq!(blocked(&c, "codex::").unwrap(), Some(Fault::Network));
        for known in [
            "codex:provider-a:model-one",
            "codex:provider-b:model-two",
            "pi::",
        ] {
            assert_eq!(blocked(&c, known).unwrap(), None);
        }
    }

    #[test]
    fn cooldowns_expire_and_recover_without_touching_task_or_session_exclusions() {
        let (_dir, db, _) = dispatch::tests::fixture();
        let c = db.write();
        c.execute(
            "INSERT INTO dispatch_exclusions(scope,kind,subject) VALUES('t','session','x')",
            [],
        )
        .unwrap();
        let key = "codex:provider-a:model-one";
        for fault in [Fault::Limit, Fault::Auth, Fault::Network] {
            record(&c, key, fault).unwrap();
            assert_eq!(blocked(&c, key).unwrap(), Some(fault));
            let remaining:i64=c.query_row("SELECT expires-unixepoch() FROM dispatch_exclusions WHERE scope='' AND kind='model'",[],|r|r.get(0)).unwrap();
            assert!(remaining > 0 && remaining <= if fault == Fault::Network { 30 } else { 300 });
            c.execute("UPDATE dispatch_exclusions SET expires=unixepoch()-1 WHERE scope='' AND kind='model'",[]).unwrap();
            assert_eq!(blocked(&c, key).unwrap(), None);
            record(&c, key, fault).unwrap();
            assert_eq!(blocked(&c, key).unwrap(), Some(fault));
            clear(&c, key).unwrap();
            assert_eq!(blocked(&c, key).unwrap(), None);
        }
        assert!(c.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_exclusions WHERE scope='t' AND kind='session' AND subject='x' AND expires IS NULL)",[],|r|r.get::<_,bool>(0)).unwrap());
    }
}
