CREATE TABLE IF NOT EXISTS slot_live_quota (
    slot_id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    primary_remaining_pct INTEGER,
    primary_resets_at TEXT,
    secondary_remaining_pct INTEGER,
    secondary_resets_at TEXT,
    credits_balance TEXT,
    credits_unlimited INTEGER NOT NULL DEFAULT 0,
    synced_at TEXT NOT NULL,
    raw_note TEXT,
    FOREIGN KEY (slot_id) REFERENCES provider_slots(slot_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS task_gates (
    task_id TEXT NOT NULL,
    gate_name TEXT NOT NULL,
    status TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    note TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (task_id, gate_name)
);

CREATE TABLE IF NOT EXISTS task_control_commands (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    command_type TEXT NOT NULL,
    payload TEXT,
    consumed INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_task_control_pending
    ON task_control_commands (task_id, consumed, created_at);
