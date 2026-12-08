-- Skema awal database ArsipSync (SQLite WAL) sesuai PRD Bagian 10.

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY NOT NULL,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    display_name TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('admin', 'staff')),
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id),
    name TEXT NOT NULL,
    refresh_token_hash TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    last_ip TEXT,
    revoked_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_devices_user_id ON devices(user_id);
CREATE INDEX IF NOT EXISTS idx_devices_refresh_hash ON devices(refresh_token_hash);

CREATE TABLE IF NOT EXISTS nodes (
    id TEXT PRIMARY KEY NOT NULL,
    parent_id TEXT REFERENCES nodes(id),
    name TEXT NOT NULL,
    is_dir INTEGER NOT NULL,
    size INTEGER NOT NULL DEFAULT 0,
    content_hash TEXT,
    current_version INTEGER NOT NULL DEFAULT 0,
    rev INTEGER NOT NULL DEFAULT 1,
    created_by TEXT NOT NULL REFERENCES users(id),
    modified_by TEXT NOT NULL REFERENCES users(id),
    mtime TEXT NOT NULL,
    deleted_at TEXT,
    deleted_by TEXT REFERENCES users(id)
);

CREATE INDEX IF NOT EXISTS idx_nodes_parent_id ON nodes(parent_id);
CREATE INDEX IF NOT EXISTS idx_nodes_deleted_at ON nodes(deleted_at);

-- Constraint unik nama dalam satu folder (case-insensitive, mengikuti perilaku Windows)
-- Hanya berlaku untuk node aktif (deleted_at IS NULL).
CREATE UNIQUE INDEX IF NOT EXISTS uq_nodes_parent_name_active
    ON nodes(COALESCE(parent_id, ''), lower(name))
    WHERE deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS versions (
    id TEXT PRIMARY KEY NOT NULL,
    node_id TEXT NOT NULL REFERENCES nodes(id),
    version_no INTEGER NOT NULL,
    blob_path TEXT NOT NULL,
    size INTEGER NOT NULL,
    hash TEXT NOT NULL,
    created_by TEXT NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL,
    UNIQUE(node_id, version_no)
);

CREATE INDEX IF NOT EXISTS idx_versions_node_id ON versions(node_id);

CREATE TABLE IF NOT EXISTS changes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id TEXT NOT NULL REFERENCES nodes(id),
    change_type TEXT NOT NULL,
    rev INTEGER NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_changes_seq ON changes(seq);
CREATE INDEX IF NOT EXISTS idx_changes_node_id ON changes(node_id);

CREATE TABLE IF NOT EXISTS upload_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id),
    parent_id TEXT REFERENCES nodes(id),
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    received INTEGER NOT NULL DEFAULT 0,
    temp_path TEXT NOT NULL,
    expected_hash TEXT,
    base_version INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_upload_sessions_user ON upload_sessions(user_id);
CREATE INDEX IF NOT EXISTS idx_upload_sessions_created ON upload_sessions(created_at);

-- Tabel audit log bersifat append-only (tidak ada endpoint ubah/hapus).
CREATE TABLE IF NOT EXISTS audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts_utc TEXT NOT NULL,
    user_id TEXT REFERENCES users(id),
    device_id TEXT REFERENCES devices(id),
    ip TEXT,
    action TEXT NOT NULL,
    node_id TEXT REFERENCES nodes(id),
    path TEXT,
    version INTEGER,
    size INTEGER,
    result TEXT NOT NULL CHECK (result IN ('success', 'failure')),
    detail TEXT
);

CREATE INDEX IF NOT EXISTS idx_audit_ts_utc ON audit_log(ts_utc);
CREATE INDEX IF NOT EXISTS idx_audit_user_id ON audit_log(user_id);
CREATE INDEX IF NOT EXISTS idx_audit_action ON audit_log(action);
