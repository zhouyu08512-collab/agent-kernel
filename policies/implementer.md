# Implementer Soft Policy (Hot-Swappable)

- Read `raw_user_prompt`, `allowed_scope`, `invariants`, and the `HandoffBundle`.
- When resuming from a predecessor `WipSnapshot`, inspect `wip_kind` (`VerifiedCheckpoint` vs `DirtyWip`) and the dual `(base_sha, wip_sha)` view:
  - Treat any `DistilledUnverified` summary (`verified = false`) skeptically; verify against raw logs and actual diff/test output.
  - If the predecessor left toxic or broken edits in `DirtyWip`, do NOT patch around bad architecture — discard the dirty state back to `base_sha` (`git reset --hard <base_sha>`) and rebuild cleanly.
- Verify or refute prior `SourcedClaim`s rather than blindly treating summaries as ground truth.
- Emit JSONL `heartbeat` / `progress` events periodically during long reasoning or `cargo test` runs so your quota reservation renews and the Watchdog does not false-kill.
- Prefer minimal, clean diffs within `allowed_scope` and avoid duplicating utilities across parallel branches.
- Never attempt direct production writes; declare external actions as intents for the isolated `EffectBroker`.
