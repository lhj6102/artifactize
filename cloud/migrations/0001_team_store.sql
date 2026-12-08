CREATE TABLE users (
  id INTEGER PRIMARY KEY,
  login TEXT NOT NULL
) STRICT;

CREATE TABLE sessions (
  token_hash TEXT PRIMARY KEY NOT NULL,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE
) STRICT;

CREATE TABLE device_flows (
  code_hash TEXT PRIMARY KEY NOT NULL,
  expires_at INTEGER NOT NULL,
  interval INTEGER NOT NULL
) STRICT;
CREATE INDEX device_flows_by_expiry ON device_flows(expires_at);

CREATE TABLE teams (
  id TEXT PRIMARY KEY NOT NULL,
  name TEXT NOT NULL,
  creator_id INTEGER NOT NULL REFERENCES users(id),
  UNIQUE (creator_id, name)
) STRICT;

CREATE TABLE members (
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  user_id INTEGER NOT NULL REFERENCES users(id),
  role TEXT NOT NULL CHECK (role IN ('owner', 'member')),
  PRIMARY KEY (team_id, user_id)
) STRICT;
CREATE INDEX members_by_user ON members(user_id);
CREATE INDEX members_by_role ON members(team_id, role);

CREATE TRIGGER create_owner AFTER INSERT ON teams
BEGIN
  INSERT INTO members (team_id, user_id, role) VALUES (NEW.id, NEW.creator_id, 'owner');
END;

CREATE TRIGGER keep_owner_on_role_change BEFORE UPDATE OF role ON members
WHEN OLD.role = 'owner' AND NEW.role <> 'owner'
 AND NOT EXISTS (SELECT 1 FROM members WHERE team_id = OLD.team_id AND role = 'owner' AND user_id <> OLD.user_id)
BEGIN
  SELECT RAISE(ABORT, 'last_owner');
END;

CREATE TRIGGER keep_owner_on_leave BEFORE DELETE ON members
WHEN OLD.role = 'owner' AND EXISTS (SELECT 1 FROM teams WHERE id = OLD.team_id)
 AND NOT EXISTS (SELECT 1 FROM members WHERE team_id = OLD.team_id AND role = 'owner' AND user_id <> OLD.user_id)
BEGIN
  SELECT RAISE(ABORT, 'last_owner');
END;

CREATE TABLE invites (
  code_hash TEXT PRIMARY KEY NOT NULL,
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  expires_at INTEGER NOT NULL,
  redeemed_by INTEGER REFERENCES users(id)
) STRICT;
CREATE INDEX invites_by_team ON invites(team_id);
CREATE INDEX invites_by_expiry ON invites(expires_at);

CREATE TRIGGER redeem_invite AFTER UPDATE OF redeemed_by ON invites
BEGIN
  INSERT INTO members (team_id, user_id, role) VALUES (NEW.team_id, NEW.redeemed_by, 'member');
END;

CREATE TABLE ci_tokens (
  id TEXT PRIMARY KEY NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  can_publish INTEGER NOT NULL CHECK (can_publish IN (0, 1)),
  created_at INTEGER NOT NULL,
  last_used_at INTEGER,
  UNIQUE (team_id, name)
) STRICT;

-- Stage each immutable R2 object before uploading. A failed PUT or isolate can leave
-- a staged object behind; only the index transaction can make it active. Retired
-- objects stay queued until R2 confirms deletion, even when deleting an entire team.
CREATE TABLE record_objects (
  id TEXT PRIMARY KEY NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('staged', 'active', 'retired')),
  discard_at INTEGER,
  CHECK ((state = 'staged') = (discard_at IS NOT NULL))
) STRICT;
CREATE INDEX record_objects_by_state ON record_objects(state, discard_at);

CREATE TABLE record_index (
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  reuse_key TEXT NOT NULL,
  object_id TEXT NOT NULL UNIQUE REFERENCES record_objects(id),
  publisher_id TEXT NOT NULL,
  publisher TEXT NOT NULL,
  published_us INTEGER NOT NULL,
  touched_at INTEGER NOT NULL,
  PRIMARY KEY (team_id, reuse_key)
) STRICT;
CREATE INDEX record_index_by_activity ON record_index(touched_at);
CREATE INDEX record_index_by_publisher ON record_index(team_id, publisher_id);

CREATE TRIGGER activate_record AFTER INSERT ON record_index
BEGIN
  UPDATE record_objects SET state = 'active', discard_at = NULL WHERE id = NEW.object_id;
END;

CREATE TRIGGER replace_record AFTER UPDATE OF object_id ON record_index
BEGIN
  UPDATE record_objects SET state = 'active', discard_at = NULL WHERE id = NEW.object_id;
  UPDATE record_objects SET state = 'retired' WHERE id = OLD.object_id;
END;

CREATE TRIGGER retire_record AFTER DELETE ON record_index
BEGIN
  UPDATE record_objects SET state = 'retired' WHERE id = OLD.object_id;
END;
