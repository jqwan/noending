-- One key across CLI and MCP writes. Domain receipts remain the only
-- source of successful task, local delivery and receive results.
CREATE TABLE IF NOT EXISTS cli_requests (
    actor TEXT NOT NULL,
    request_id TEXT NOT NULL,
    operation TEXT NOT NULL,
    digest BLOB NOT NULL CHECK(length(digest) = 32),
    subject TEXT,
    result TEXT CHECK(result IS NULL OR json_valid(result)),
    PRIMARY KEY(actor, request_id)
) WITHOUT ROWID;
