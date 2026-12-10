use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::domain::{HandoffBundle, KernelError, Result};
use crate::quota::HandoffAuditRecord;

const TEMPLATE_AGENTS_MD: &str = r#"# AGENTS.md — Cross-Agent Project Rules

Shared conventions for Codex, Antigravity, Gemini, Claude, and human contributors.

## 1. Commands (Verify Locally Before Claiming Done)
- Build / Typecheck: `<fill in, e.g. cargo check / npm run typecheck>`
- Tests: `<fill in, e.g. cargo test / npm test>`
- Lint / Format: `<fill in, e.g. cargo clippy -- -D warnings>`

## 2. Hard Boundaries
- Respect task `allowed_scope`; do not touch unrelated modules.
- NEVER add skip/disable tags (`#[ignore]`, `.skip(`, `eslint-disable`, `@ts-ignore`) or weaken assertions to make CI pass.
- NEVER edit release-gate configs or existing tests unless explicitly authorized.
- Never write secrets into code, logs, or prompts.

## 3. Progressive Context Map
- Architecture & module map: `docs/repository-map.md`
- Active vertical-slice contracts: `contracts/`
- Optional project-local role overrides: `.agent-kernel/roles/`
"#;

const TEMPLATE_REPO_MAP_MD: &str = r#"# Repository Map

Keep this map concise (< 50 lines) so local and cloud agents locate modules and nearest tests without scanning the entire repo.

- Entry / CLI: `src/`
- Domain & invariants: `src/domain/`
- External adapters / APIs: `src/adapters/`
- Contracts (shared schemas/slices): `contracts/`
- Tests (unit & integration): `tests/`

Before editing any module, locate its nearest test file and read the relevant slice contract in `contracts/`.
"#;

const TEMPLATE_CONTRACTS_README: &str = r#"# Incremental Contracts & Tracer-Bullet Slices

Do NOT block all parallel work waiting for a giant upfront PRD.
Define one vertical slice (`slice-template.md`) per confirmed interface or user journey so frontend, backend, and tests unlock incrementally as soon as each contract lands.
"#;

const TEMPLATE_SLICE_MD: &str = r#"# Slice Contract: <slice-name>

- **Spec Revision**: `rev 1`
- **Verbatim User Goal**: `<paste developer raw_user_prompt here>`
- **First Vertical Path (Tracer Bullet)**: `<e.g. login -> create item -> reload persists>`
- **Interface / Schema Shape**: `<link OpenAPI / SQL / TS types>`
- **Behavioral & Auth Invariants**: `<e.g. role check enforced; idempotency_key required>`
- **Executable Checks**: `<commands / E2E probe; note any non-hermetic preconditions>`
"#;

const TEMPLATE_ROLES_README: &str = r#"# Project Role Overrides (Progressive Disclosure)

By default, every worker inherits global role policies from `agent-kernel/policies/*.md`.
Create a file here (e.g. `implementer.md`, `reviewer.md`) ONLY when this repository needs extra domain rules; `agent-kernel` merges them automatically at dispatch time.
"#;

fn write_if_missing_or_force(
    path: &Path,
    content: &str,
    force: bool,
    written: &mut Vec<PathBuf>,
) -> Result<()> {
    if path.exists() && !force {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| KernelError::StoreError(e.to_string()))?;
    }
    std::fs::write(path, content).map_err(|e| KernelError::StoreError(e.to_string()))?;
    written.push(path.to_path_buf());
    Ok(())
}

/// Initializes the minimal Two-Tier `.md` standard inside a target repository:
/// 1. `AGENTS.md`
/// 2. `docs/repository-map.md`
/// 3. `contracts/README.md` + `contracts/slice-template.md`
/// 4. `.agent-kernel/roles/README.md`
///
/// Existing files are preserved unless `force == true`.
pub fn scaffold_project(repo_path: &Path, force: bool) -> Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    write_if_missing_or_force(
        &repo_path.join("AGENTS.md"),
        TEMPLATE_AGENTS_MD,
        force,
        &mut written,
    )?;
    write_if_missing_or_force(
        &repo_path.join("docs/repository-map.md"),
        TEMPLATE_REPO_MAP_MD,
        force,
        &mut written,
    )?;
    write_if_missing_or_force(
        &repo_path.join("contracts/README.md"),
        TEMPLATE_CONTRACTS_README,
        force,
        &mut written,
    )?;
    write_if_missing_or_force(
        &repo_path.join("contracts/slice-template.md"),
        TEMPLATE_SLICE_MD,
        force,
        &mut written,
    )?;
    write_if_missing_or_force(
        &repo_path.join(".agent-kernel/roles/README.md"),
        TEMPLATE_ROLES_README,
        force,
        &mut written,
    )?;
    Ok(written)
}

/// Renders deterministic `HANDOFF.md` and `AUDIT_REPORT.md` directly from SQLite/PG
/// truth so parallel agents never fight over merge conflicts in shared markdown logs.
pub fn export_markdown_reports(
    bundle: &HandoffBundle,
    audits: &[HandoffAuditRecord],
    out_dir: &Path,
) -> Result<(PathBuf, PathBuf)> {
    export_markdown_reports_with_models(bundle, audits, &[], out_dir)
}

/// Renders deterministic `HANDOFF.md` and `AUDIT_REPORT.md` directly from SQLite/PG
/// truth plus optional resolved model & reasoning-effort metadata.
pub fn export_markdown_reports_with_models(
    bundle: &HandoffBundle,
    audits: &[HandoffAuditRecord],
    model_rows: &[(String, String, Option<String>, Option<String>)],
    out_dir: &Path,
) -> Result<(PathBuf, PathBuf)> {
    std::fs::create_dir_all(out_dir).map_err(|e| KernelError::StoreError(e.to_string()))?;

    let mut handoff_md = String::new();
    let _ = writeln!(handoff_md, "# Handoff Report — Task `{}`\n", bundle.task.id);
    let _ = writeln!(
        handoff_md,
        "- **Stage**: `{:?}`\n- **Spec Revision**: `{}`\n- **Base SHA**: `{}`\n- **Lease**: holder=`{:?}`, epoch=`{}`\n",
        bundle.task.stage,
        bundle.latest_spec.spec_rev,
        bundle.task.base_sha,
        bundle.task.lease_holder,
        bundle.task.lease_epoch
    );
    let _ = writeln!(
        handoff_md,
        "## Verbatim User Prompt\n\n> {}\n",
        bundle.latest_spec.raw_user_prompt
    );
    let _ = writeln!(handoff_md, "## Allowed Scope & Invariants");
    let _ = writeln!(
        handoff_md,
        "- Allowed Scope: `{:?}`\n- Invariants: `{:?}`\n",
        bundle.latest_spec.allowed_scope, bundle.latest_spec.invariants
    );

    let _ = writeln!(
        handoff_md,
        "## Active Candidates & Sourced Claims ({})",
        bundle.valid_candidates.len()
    );
    for c in &bundle.valid_candidates {
        let _ = writeln!(
            handoff_md,
            "- Subtask `{}` by `{}` (`candidate_sha={}`)",
            c.subtask_id, c.worker_id, c.candidate_sha
        );
        for cl in &c.claims {
            let _ = writeln!(
                handoff_md,
                "  - [{}] {} (`{}` @ `{}`)",
                cl.id, cl.claim, cl.source_ref, cl.applicable_sha
            );
        }
    }

    let _ = writeln!(
        handoff_md,
        "\n## Open Suspensions ({}) & Pending Effects ({})",
        bundle.open_suspensions.len(),
        bundle.pending_or_unknown_effects.len()
    );
    for s in &bundle.open_suspensions {
        let _ = writeln!(
            handoff_md,
            "- Suspension `{}` reason=`{:?}` resume=`{:?}` spec_rev=`{}`",
            s.id, s.pause_reason, s.resume_stage, s.bound_spec_rev
        );
    }

    let mut audit_md = String::new();
    let _ = writeln!(
        audit_md,
        "# Audit & Verification Report — Task `{}`\n",
        bundle.task.id
    );
    let _ = writeln!(
        audit_md,
        "## Fresh Verifications ({})",
        bundle.valid_verifications.len()
    );
    for v in &bundle.valid_verifications {
        let _ = writeln!(
            audit_md,
            "- `{}` status=`{:?}` sha=`{}` gate=`{}` summary={}",
            v.oracle_id, v.status, v.verified_sha, v.is_release_gate, v.summary
        );
    }
    let _ = writeln!(
        audit_md,
        "\n## Stale Verifications ({})",
        bundle.stale_verifications.len()
    );
    for v in &bundle.stale_verifications {
        let _ = writeln!(
            audit_md,
            "- `{}` (spec_rev={}, sha={}) — STALE",
            v.oracle_id, v.spec_rev, v.verified_sha
        );
    }
    let _ = writeln!(audit_md, "\n## Subtask Handoffs ({})", audits.len());
    for h in audits {
        let _ = writeln!(
            audit_md,
            "- #{} `{}` from `{}` -> `{:?}` (`{:?}`, base=`{}`, wip=`{}`, ref=`{}`): {}",
            h.handoff_no,
            h.subtask_id,
            h.from_slot_id,
            h.to_slot_id,
            h.wip_kind,
            h.base_sha,
            h.wip_sha,
            h.wip_ref,
            h.reason
        );
    }
    if !model_rows.is_empty() {
        let _ = writeln!(handoff_md, "\n## Executed Models & Reasoning Effort");
        let _ = writeln!(audit_md, "\n## Executed Models & Reasoning Effort");
        for (sub_id, slot_id, model, effort) in model_rows {
            let line = format!(
                "- `{sub_id}` · slot=`{slot_id}` · model=`{}` · effort=`{}`",
                model.as_deref().unwrap_or("slot-default"),
                effort.as_deref().unwrap_or("default")
            );
            let _ = writeln!(handoff_md, "{line}");
            let _ = writeln!(audit_md, "{line}");
        }
    }

    let handoff_path = out_dir.join("HANDOFF.md");
    let audit_path = out_dir.join("AUDIT_REPORT.md");
    std::fs::write(&handoff_path, handoff_md)
        .map_err(|e| KernelError::StoreError(e.to_string()))?;
    std::fs::write(&audit_path, audit_md).map_err(|e| KernelError::StoreError(e.to_string()))?;
    Ok((handoff_path, audit_path))
}
