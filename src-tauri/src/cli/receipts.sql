-- Task writes commit their only result with the mutation. Mail and receive
-- successes use their domain receipts. An unconfirmed key is never reusable.
CREATE TABLE IF NOT EXISTS cli_requests (
    actor TEXT NOT NULL,
    request_id TEXT NOT NULL,
    operation TEXT NOT NULL,
    digest BLOB NOT NULL CHECK(length(digest) = 32),
    subject TEXT,
    result TEXT CHECK(result IS NULL OR json_valid(result)),
    PRIMARY KEY(actor, request_id)
) WITHOUT ROWID;

CREATE TRIGGER IF NOT EXISTS task_request_retire AFTER DELETE ON workstreams BEGIN
    UPDATE cli_requests SET result=NULL WHERE operation LIKE 'task:%' AND subject=OLD.id;
END;
