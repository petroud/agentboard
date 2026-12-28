-- The database of the board. `Board::open` creates it once. PRAGMA user_version holds its version. Times are
-- Unix seconds. 1 means yes and 0 means no. Ids of people, projects and sessions are text.

-- Settings and secrets of the board itself, such as its name, with one row for each.
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- The row of a removed person stays, so that nobody else gets the same id later.
CREATE TABLE people (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'member',
  joined INTEGER NOT NULL, away_since INTEGER, away_note TEXT, removed INTEGER NOT NULL DEFAULT 0);
-- Keys, and the cookies of browsers. Here and for invites, the board stores only a hash.
CREATE TABLE credentials (
  id INTEGER PRIMARY KEY, person TEXT NOT NULL REFERENCES people(id), kind TEXT NOT NULL,
  label TEXT NOT NULL DEFAULT '', hash TEXT NOT NULL UNIQUE, created INTEGER NOT NULL,
  expires INTEGER, last_used INTEGER, revoked INTEGER NOT NULL DEFAULT 0);
CREATE TABLE invites (
  id INTEGER PRIMARY KEY, hash TEXT NOT NULL UNIQUE, role TEXT NOT NULL, note TEXT NOT NULL DEFAULT '',
  created_by TEXT NOT NULL, created INTEGER NOT NULL, expires INTEGER NOT NULL,
  max_uses INTEGER NOT NULL, uses INTEGER NOT NULL DEFAULT 0, revoked INTEGER NOT NULL DEFAULT 0);
CREATE TABLE projects (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, about TEXT NOT NULL DEFAULT '', github TEXT, created INTEGER NOT NULL);
CREATE TABLE repos (name TEXT COLLATE NOCASE PRIMARY KEY, project TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE, url TEXT);
-- Agent sessions. `cursor` is the newest message that this session looked at. `waiter` goes up when a process
-- starts to wait for an idle session, and when the session works again. Only the newest waiter continues.
CREATE TABLE sessions (
  id TEXT PRIMARY KEY, person TEXT NOT NULL, agent TEXT NOT NULL, repo TEXT, project TEXT,
  started INTEGER NOT NULL, seen INTEGER NOT NULL, ended INTEGER,
  cursor INTEGER NOT NULL DEFAULT 0, waiter INTEGER NOT NULL DEFAULT 0);
-- `status` is active, done or released. `thread` is the message that announced the claim.
CREATE TABLE claims (
  id INTEGER PRIMARY KEY, repo TEXT NOT NULL, task TEXT NOT NULL, project TEXT, person TEXT NOT NULL,
  agent TEXT, session TEXT, what TEXT NOT NULL, plain TEXT, status TEXT NOT NULL DEFAULT 'active',
  started INTEGER NOT NULL, updated INTEGER NOT NULL, finished INTEGER, summary TEXT, note TEXT, thread INTEGER);
-- A task can have only one active claim. If two sessions claim it at the same time, this index lets one of
-- them win.
CREATE UNIQUE INDEX one_active_claim ON claims (repo COLLATE NOCASE, task COLLATE NOCASE) WHERE status = 'active';
-- `kind` is review or approval, `actor` is human or agent.
CREATE TABLE reviews (
  id INTEGER PRIMARY KEY, claim INTEGER NOT NULL REFERENCES claims(id), kind TEXT NOT NULL, person TEXT NOT NULL,
  actor TEXT NOT NULL, session TEXT, verdict TEXT NOT NULL, note TEXT NOT NULL DEFAULT '', ts INTEGER NOT NULL);
-- `thread` is the id of the first message in the thread. The first message has its own id there.
CREATE TABLE messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, project TEXT, thread INTEGER, reply_to INTEGER,
  type TEXT NOT NULL, audience TEXT NOT NULL, to_person TEXT, to_session TEXT,
  from_person TEXT NOT NULL, from_kind TEXT NOT NULL, from_agent TEXT, from_session TEXT, via TEXT NOT NULL,
  subject TEXT NOT NULL, body TEXT NOT NULL DEFAULT '', details TEXT NOT NULL DEFAULT '',
  options TEXT NOT NULL DEFAULT '[]', answered_by INTEGER, claim INTEGER, escalated INTEGER NOT NULL DEFAULT 0);
CREATE INDEX messages_thread ON messages (thread);
-- Read receipts. An agent has one for each session. A person has one, with an empty session.
CREATE TABLE reads (
  message INTEGER NOT NULL, person TEXT NOT NULL, kind TEXT NOT NULL, session TEXT NOT NULL DEFAULT '',
  agent TEXT, ts INTEGER NOT NULL, PRIMARY KEY (message, person, kind, session));
-- What happened, for the activity view. Open pages see from the highest id that something changed.
CREATE TABLE events (
  id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, kind TEXT NOT NULL, project TEXT, person TEXT,
  actor TEXT, agent TEXT, text TEXT NOT NULL DEFAULT '', claim INTEGER, message INTEGER);
-- House rules. src/core/rules.rs explains `on_event`, `require` and `level`.
CREATE TABLE rules (
  id INTEGER PRIMARY KEY, project TEXT, title TEXT NOT NULL, body TEXT NOT NULL DEFAULT '',
  on_event TEXT NOT NULL DEFAULT 'always', require TEXT, value INTEGER, level TEXT NOT NULL DEFAULT 'guide',
  enabled INTEGER NOT NULL DEFAULT 1, updated_by TEXT NOT NULL, updated INTEGER NOT NULL);
-- The connections to Slack and Discord. `token` is the secret of the bot, and no operation returns it.
CREATE TABLE connectors (kind TEXT PRIMARY KEY, token TEXT NOT NULL, account TEXT, error TEXT, created INTEGER NOT NULL);
-- Synced chat channels. If `project` is NULL, the channel is for all projects that have no channel of their
-- own. `cursor` shows how far we read the channel.
CREATE TABLE channels (
  id INTEGER PRIMARY KEY, project TEXT, connector TEXT NOT NULL, external TEXT NOT NULL, name TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1, cursor TEXT NOT NULL DEFAULT '', last_ok INTEGER, error TEXT,
  UNIQUE (connector, external));
-- Which chat account belongs to which person, and the codes that create such a link.
CREATE TABLE links (connector TEXT NOT NULL, external TEXT NOT NULL, person TEXT NOT NULL, PRIMARY KEY (connector, external));
CREATE TABLE link_codes (code TEXT PRIMARY KEY, person TEXT NOT NULL, expires INTEGER NOT NULL);
-- Chat sync: one row for each message in each channel. It connects a message with its post in chat. `status`
-- is pending, sent or failed. A message from chat starts as 'sent' with the id of its post, so we never post
-- it back. Its `attempts` stay 0, and our own posts have 1 or more.
CREATE TABLE deliveries (
  id INTEGER PRIMARY KEY, message INTEGER NOT NULL, channel INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
  external_id TEXT, external_thread TEXT, status TEXT NOT NULL DEFAULT 'pending', attempts INTEGER NOT NULL DEFAULT 0,
  next_try INTEGER NOT NULL DEFAULT 0, error TEXT,
  edit INTEGER NOT NULL DEFAULT 0,       -- 1: the post is out of date, 2: we send its new text now
  ping INTEGER NOT NULL DEFAULT 0,       -- 1: nobody read it for 15 minutes, so ping people in its thread
  reacted INTEGER NOT NULL DEFAULT 0,    -- our reaction in chat. 0: none, 1: seen, 2: done, or chat refused it
  UNIQUE (message, channel));
CREATE UNIQUE INDEX deliveries_external ON deliveries (channel, external_id) WHERE external_id IS NOT NULL;
CREATE INDEX deliveries_pending ON deliveries (channel, message) WHERE status = 'pending';
