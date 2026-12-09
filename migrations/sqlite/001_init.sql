CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    stage_json TEXT NOT NULL,
    current_spec_rev INTEGER NOT NULL,
    lease_holder TEXT,
    lease_epoch INTEGER NOT NULL DEFAULT 0,
    lease_expires_at TEXT,
    base_sha TEXT NOT NULL,
    budget_max_attempts INTEGER NOT NULL,
    attempts_used INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS spec_revisions (
    task_id TEXT NOT NULL,
    spec_rev INTEGER NOT NULL,
    raw_user_prompt TEXT NOT NULL,
    allowed_scope_json TEXT NOT NULL,
    invariants_json TEXT NOT NULL,
    contract_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (task_id, spec_rev),
    FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS suspensions (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    pause_reason TEXT NOT NULL,
    resume_stage_json TEXT NOT NULL,
    bound_spec_rev INTEGER NOT NULL,
    bound_candidate_sha TEXT,
    bound_effect_id TEXT,
    options_json TEXT NOT NULL,
    resolved_at TEXT,
    resolution_json TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS candidates (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    spec_rev INTEGER NOT NULL,
    subtask_id TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    candidate_sha TEXT NOT NULL,
    combined_tree_sha TEXT,
    claims_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS verifications (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    spec_rev INTEGER NOT NULL,
    verified_sha TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    env_lock_hash TEXT NOT NULL,
    oracle_id TEXT NOT NULL,
    oracle_hash TEXT NOT NULL,
    is_release_gate INTEGER NOT NULL,
    mode_json TEXT NOT NULL,
    kind_json TEXT NOT NULL,
    status TEXT NOT NULL,
    summary TEXT NOT NULL,
    artifact_log_path TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_verifications_hermetic_lookup
    ON verifications (verified_sha, oracle_id, oracle_hash, env_lock_hash, status);

CREATE TABLE IF NOT EXISTS approvals (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    approval_kind TEXT NOT NULL,
    bound_spec_rev INTEGER NOT NULL,
    bound_target_sha TEXT,
    bound_effect_id TEXT,
    approver TEXT NOT NULL,
    approved_at TEXT NOT NULL,
    invalidated_reason TEXT,
    FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS external_effects (
    effect_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    spec_rev INTEGER NOT NULL,
    target_sha TEXT NOT NULL,
    target_system TEXT NOT NULL,
    action_type TEXT NOT NULL,
    idempotency_key TEXT NOT NULL UNIQUE,
    supports_idempotent_retry INTEGER NOT NULL,
    supports_reconcile_query INTEGER NOT NULL,
    state_json TEXT NOT NULL,
    approval_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
);
