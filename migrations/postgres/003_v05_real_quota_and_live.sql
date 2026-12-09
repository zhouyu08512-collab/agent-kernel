CREATE TABLE IF NOT EXISTS slot_live_quota (
    slot_id TEXT PRIMARY KEY REFERENCES provider_slots(slot_id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    primary_remaining_pct INTEGER,
    primary_resets_at TIMESTAMPTZ,
    secondary_remaining_pct INTEGER,
    secondary_resets_at TIMESTAMPTZ,
    credits_balance TEXT,
    credits_unlimited BOOLEAN NOT NULL DEFAULT FALSE,
    synced_at TIMESTAMPTZ NOT NULL,
    raw_note TEXT
);

CREATE TABLE IF NOT EXISTS task_gates (
    task_id TEXT NOT NULL,
    gate_name TEXT NOT NULL,
    status TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    note TEXT,
    updated_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (task_id, gate_name)
);

CREATE TABLE IF NOT EXISTS task_control_commands (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    command_type TEXT NOT NULL,
    payload TEXT,
    consumed BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_task_control_pending
    ON task_control_commands (task_id, consumed, created_at);
