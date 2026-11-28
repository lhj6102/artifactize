CREATE TABLE chat_sessions(
    id TEXT PRIMARY KEY,
    worktree TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX chat_by_worktree ON chat_sessions(worktree,updated_at DESC,id DESC);
CREATE TABLE chat_active_turns(
    session_id TEXT PRIMARY KEY REFERENCES chat_sessions(id) ON DELETE CASCADE,
    owner_pid INTEGER NOT NULL,
    owner_start_time INTEGER NOT NULL,
    data TEXT NOT NULL
);
CREATE TABLE chat_pending_permissions(
    session_id TEXT NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    owner_token TEXT NOT NULL,
    permission_id TEXT NOT NULL,
    rpc_request_id TEXT NOT NULL,
    title TEXT NOT NULL,
    tool_kind TEXT NOT NULL,
    summary TEXT NOT NULL,
    detail TEXT,
    options_json TEXT NOT NULL,
    status TEXT NOT NULL,
    selected_option_id TEXT,
    created_at TEXT NOT NULL,
    resolved_at TEXT,
    PRIMARY KEY(session_id, owner_token, permission_id)
);
CREATE INDEX chat_permissions_open ON chat_pending_permissions(session_id, status)
    WHERE status = 'PENDING';
