-- Delivery state contains no device credentials or grants. Epochs are local
-- workspace reset boundaries, not authorization capabilities.
CREATE TABLE IF NOT EXISTS remote_mail_links (
  namespace TEXT NOT NULL CHECK(namespace IN ('peers','personal-mail')),
  peer_id TEXT NOT NULL,
  epoch TEXT NOT NULL,
  remote_epoch TEXT,
  next_seq INTEGER NOT NULL CHECK(next_seq >= 0),
  read_acks TEXT NOT NULL DEFAULT '[]' CHECK(json_type(read_acks)='array'),
  through_seq INTEGER NOT NULL CHECK(through_seq >= 0),
  PRIMARY KEY(namespace, peer_id)
);
CREATE TABLE IF NOT EXISTS remote_mail_sent (
  namespace TEXT NOT NULL,
  peer_id TEXT NOT NULL,
  message_id TEXT NOT NULL,
  seq INTEGER NOT NULL CHECK(seq > 0),
  actor TEXT NOT NULL,
  event_key TEXT,
  payload TEXT NOT NULL,
  PRIMARY KEY(namespace, peer_id, message_id),
  UNIQUE(namespace, peer_id, seq),
  UNIQUE(actor, event_key),
  FOREIGN KEY(namespace, peer_id) REFERENCES remote_mail_links(namespace, peer_id)
);
CREATE TABLE IF NOT EXISTS remote_mail_epochs (
  namespace TEXT NOT NULL,
  peer_id TEXT NOT NULL,
  remote_epoch TEXT NOT NULL,
  PRIMARY KEY(namespace, peer_id, remote_epoch),
  FOREIGN KEY(namespace, peer_id) REFERENCES remote_mail_links(namespace, peer_id)
);
CREATE TABLE IF NOT EXISTS remote_mail_received (
  namespace TEXT NOT NULL,
  peer_id TEXT NOT NULL,
  remote_epoch TEXT NOT NULL,
  remote_id TEXT NOT NULL,
  seq INTEGER NOT NULL CHECK(seq > 0),
  payload TEXT NOT NULL,
  PRIMARY KEY(namespace, peer_id, remote_epoch, remote_id),
  UNIQUE(namespace, peer_id, remote_epoch, seq),
  FOREIGN KEY(namespace, peer_id) REFERENCES remote_mail_links(namespace, peer_id)
);

-- Polling is bounded by outstanding work. An explicit history query is separate.
CREATE INDEX IF NOT EXISTS remote_mail_queue ON remote_mail_sent(namespace,peer_id,seq)
 WHERE json_extract(payload,'$.status')='queued';
CREATE INDEX IF NOT EXISTS remote_mail_by_actor ON remote_mail_sent(namespace,peer_id,actor,seq);
CREATE INDEX IF NOT EXISTS remote_mail_late_read ON remote_mail_received(namespace,peer_id,remote_epoch,seq)
 WHERE json_extract(payload,'$.pending_read')=1;
