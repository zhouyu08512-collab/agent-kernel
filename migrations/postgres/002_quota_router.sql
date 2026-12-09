CREATE TABLE IF NOT EXISTS provider_slots (
    slot_id TEXT PRIMARY KEY,
    vendor TEXT NOT NULL,
    model_tier TEXT NOT NULL,
    slot_class_json JSONB NOT NULL,
    adapter_program TEXT NOT NULL,
    adapter_args_json JSONB NOT NULL,
    profile_dir TEXT,
    context_window_tokens BIGINT NOT NULL,
    capabilities_json JSONB NOT NULL,
    max_concurrency BIGINT NOT NULL,
    priority_reserve_pct BIGINT NOT NULL DEFAULT 20,
    soft_window_hours BIGINT NOT NULL DEFAULT 5,
    soft_window_max_tokens BIGINT NOT NULL,
    tokens_used_in_window BIGINT NOT NULL DEFAULT 0,
    window_started_at TIMESTAMPTZ NOT NULL,
    health_state_json JSONB NOT NULL,
    last_used_task_id TEXT,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS quota_reservations (
    reservation_id TEXT PRIMARY KEY,
    slot_id TEXT NOT NULL REFERENCES provider_slots(slot_id) ON DELETE CASCADE,
    task_id TEXT NOT NULL,
    subtask_id TEXT NOT NULL,
    lease_epoch BIGINT NOT NULL,
    priority TEXT NOT NULL,
    estimated_tokens BIGINT NOT NULL,
    actual_tokens BIGINT NOT NULL DEFAULT 0,
    cached_tokens BIGINT NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    settled_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_quota_reservations_slot_active
    ON quota_reservations (slot_id, status, expires_at);

CREATE TABLE IF NOT EXISTS subtask_handoffs (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    subtask_id TEXT NOT NULL,
    handoff_no BIGINT NOT NULL,
    from_slot_id TEXT NOT NULL,
    to_slot_id TEXT,
    wip_kind TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    wip_ref TEXT NOT NULL,
    wip_sha TEXT NOT NULL,
    reason TEXT NOT NULL,
    deterministic_facts_json JSONB NOT NULL,
    distilled_summary_json JSONB,
    raw_log_path TEXT,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_subtask_handoffs_lookup
    ON subtask_handoffs (task_id, subtask_id, handoff_no);
