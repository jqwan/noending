-- Only unfinished attempts survive. The operation ID is also the stable notice key.
CREATE TABLE IF NOT EXISTS session_recovery (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    operation_id TEXT NOT NULL UNIQUE,
    native_id TEXT NOT NULL,
    previous_terminal TEXT,
    tool TEXT NOT NULL,
    managed INTEGER NOT NULL CHECK(managed IN (0,1)),
    reason TEXT NOT NULL CHECK(reason IN ('working','waiting','upgrade')),
    expected_build TEXT,
    previous_build TEXT,
    attempt INTEGER NOT NULL DEFAULT 0 CHECK(attempt >= 0),
    error TEXT,
    CHECK((reason='upgrade' AND expected_build IS NOT NULL AND previous_build IS NOT NULL)
       OR (reason!='upgrade' AND expected_build IS NULL AND previous_build IS NULL))
);

-- One session batch can cover a non-contiguous set of unread arrivals. Only
-- store their sequence keys, never duplicate letter bodies or read receipts.
CREATE TABLE IF NOT EXISTS mailbox_reminder_progress (
    seq INTEGER PRIMARY KEY REFERENCES mailbox_messages(seq) ON DELETE CASCADE,
    disposition TEXT NOT NULL CHECK(disposition IN ('pending','submitted','dismissed','passive')),
    lease_id TEXT,
    lease_until INTEGER,
    CHECK((lease_id IS NULL AND lease_until IS NULL AND disposition!='pending')
       OR (lease_id IS NOT NULL AND lease_until IS NOT NULL AND disposition!='submitted'))
);

CREATE TRIGGER IF NOT EXISTS mailbox_reminder_read AFTER UPDATE OF read_at ON mailbox_messages
WHEN NEW.read_at IS NOT NULL AND OLD.read_at IS NULL
BEGIN
    DELETE FROM mailbox_reminder_progress WHERE seq=NEW.seq;
    -- Read notifications outlive the rolling transport window.
    UPDATE remote_mail_received SET payload=json_set(payload,'$.pending_read',json('true'))
      WHERE NEW.remote_seq IS NOT NULL AND namespace IN ('peers','personal-mail')
        AND peer_id=NEW.peer_id AND remote_epoch=NEW.remote_epoch AND remote_id=NEW.remote_id
        AND seq=NEW.remote_seq AND json_extract(payload,'$.id')=NEW.id
        AND json_extract(payload,'$.status')='delivered';
END;

-- A lost client response must not reopen a session whose notice was consumed.
CREATE TRIGGER IF NOT EXISTS session_recovery_ack AFTER UPDATE OF read_at ON mailbox_messages
WHEN NEW.sender_session_id='system' AND NEW.read_at IS NOT NULL AND NEW.event_key LIKE 'recovery:%'
BEGIN
    DELETE FROM session_recovery WHERE session_id=NEW.recipient_session_id
        AND NEW.event_key='recovery:' || operation_id;
END;
