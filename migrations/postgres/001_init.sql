CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    stage_json JSONB NOT NULL,
    current_spec_rev BIGINT NOT NULL,
    lease_holder TEXT,
    lease_epoch BIGINT NOT NULL DEFAULT 0,
    lease_expires_at TIMESTAMPTZ,
    base_sha TEXT NOT NULL,
    budget_max_attempts BIGINT NOT NULL,
    attempts_used BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS spec_revisions (
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    spec_rev BIGINT NOT NULL,
    raw_user_prompt TEXT NOT NULL,
    allowed_scope_json JSONB NOT NULL,
    invariants_json JSONB NOT NULL,
    contract_json JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (task_id, spec_rev)
);

CREATE TABLE IF NOT EXISTS suspensions (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    pause_reason TEXT NOT NULL,
    resume_stage_json JSONB NOT NULL,
    bound_spec_rev BIGINT NOT NULL,
    bound_candidate_sha TEXT,
    bound_effect_id TEXT,
    options_json JSONB NOT NULL,
    resolved_at TIMESTAMPTZ,
    resolution_json JSONB,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS candidates (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    spec_rev BIGINT NOT NULL,
    subtask_id TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    candidate_sha TEXT NOT NULL,
    combined_tree_sha TEXT,
    claims_json JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS verifications (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    spec_rev BIGINT NOT NULL,
    verified_sha TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    env_lock_hash TEXT NOT NULL,
    oracle_id TEXT NOT NULL,
    oracle_hash TEXT NOT NULL,
    is_release_gate BOOLEAN NOT NULL,
    mode_json JSONB NOT NULL,
    kind_json JSONB NOT NULL,
    status TEXT NOT NULL,
    summary TEXT NOT NULL,
    artifact_log_path TEXT,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_verifications_hermetic_lookup
    ON verifications (verified_sha, oracle_id, oracle_hash, env_lock_hash, status);

CREATE TABLE IF NOT EXISTS approvals (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    approval_kind TEXT NOT NULL,
    bound_spec_rev BIGINT NOT NULL,
    bound_target_sha TEXT,
    bound_effect_id TEXT,
    approver TEXT NOT NULL,
    approved_at TIMESTAMPTZ NOT NULL,
    invalidated_reason TEXT
);

CREATE TABLE IF NOT EXISTS external_effects (
    effect_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    spec_rev BIGINT NOT NULL,
    target_sha TEXT NOT NULL,
    target_system TEXT NOT NULL,
    action_type TEXT NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    supports_idempotent_retry BOOLEAN NOT NULL,
    supports_reconcile_query BOOLEAN NOT NULL,
    state_json JSONB NOT NULL,
    approval_id TEXT,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
