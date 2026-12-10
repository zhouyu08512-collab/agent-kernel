-- Phase 2 (`T-16`): Unified Assignment Runtime + Non-Interrupting Steer/Queue (Postgres)

CREATE TABLE IF NOT EXISTS assignments (
    id TEXT PRIMARY KEY,
    root_id TEXT NOT NULL,
    parent_id TEXT,
    depth BIGINT NOT NULL DEFAULT 0,
    origin TEXT NOT NULL,
    requester_bot_id TEXT,
    assignee_bot_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    mode TEXT NOT NULL,
    status TEXT NOT NULL,
    title TEXT NOT NULL,
    brief TEXT NOT NULL,
    normalized_brief TEXT NOT NULL,
    waiting_on_bot_id TEXT,
    result_summary TEXT,
    artifacts_json TEXT NOT NULL DEFAULT '[]',
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_assignments_status_wait
    ON assignments (status, waiting_on_bot_id);

CREATE INDEX IF NOT EXISTS idx_assignments_root
    ON assignments (root_id, depth);

CREATE TABLE IF NOT EXISTS assignment_events (
    id BIGSERIAL PRIMARY KEY,
    assignment_id TEXT NOT NULL,
    from_status TEXT,
    to_status TEXT NOT NULL,
    actor TEXT NOT NULL,
    detail TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_assignment_events_aid
    ON assignment_events (assignment_id, id);

CREATE TABLE IF NOT EXISTS studio_pending_queue (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL,
    text TEXT NOT NULL,
    attachments_json TEXT NOT NULL DEFAULT '[]',
    position BIGINT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_studio_pending_queue_thread
    ON studio_pending_queue (thread_id, position);
