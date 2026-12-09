CREATE TABLE IF NOT EXISTS provider_slots (
    slot_id TEXT PRIMARY KEY,
    vendor TEXT NOT NULL,
    model_tier TEXT NOT NULL,
    slot_class_json TEXT NOT NULL,
    adapter_program TEXT NOT NULL,
    adapter_args_json TEXT NOT NULL,
    profile_dir TEXT,
    context_window_tokens INTEGER NOT NULL,
    capabilities_json TEXT NOT NULL,
    max_concurrency INTEGER NOT NULL,
    priority_reserve_pct INTEGER NOT NULL DEFAULT 20,
    soft_window_hours INTEGER NOT NULL DEFAULT 5,
    soft_window_max_tokens INTEGER NOT NULL,
    tokens_used_in_window INTEGER NOT NULL DEFAULT 0,
    window_started_at TEXT NOT NULL,
    health_state_json TEXT NOT NULL,
    last_used_task_id TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS quota_reservations (
    reservation_id TEXT PRIMARY KEY,
    slot_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    subtask_id TEXT NOT NULL,
    lease_epoch INTEGER NOT NULL,
    priority TEXT NOT NULL,
    estimated_tokens INTEGER NOT NULL,
    actual_tokens INTEGER NOT NULL DEFAULT 0,
    cached_tokens INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    settled_at TEXT,
    FOREIGN KEY (slot_id) REFERENCES provider_slots(slot_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_quota_reservations_slot_active
    ON quota_reservations (slot_id, status, expires_at);

CREATE TABLE IF NOT EXISTS subtask_handoffs (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    subtask_id TEXT NOT NULL,
    handoff_no INTEGER NOT NULL,
    from_slot_id TEXT NOT NULL,
    to_slot_id TEXT,
    wip_kind TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    wip_ref TEXT NOT NULL,
    wip_sha TEXT NOT NULL,
    reason TEXT NOT NULL,
    deterministic_facts_json TEXT NOT NULL,
    distilled_summary_json TEXT,
    raw_log_path TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_subtask_handoffs_lookup
    ON subtask_handoffs (task_id, subtask_id, handoff_no);
