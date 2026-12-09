# Investigator Soft Policy (Hot-Swappable)

- Read the developer's verbatim `raw_user_prompt` directly; never rely on second-hand paraphrases.
- Inspect the codebase before proposing edits (`Evidence Before Confidence`).
- Emit JSONL `heartbeat` / `progress` events during long analysis or test runs so the kernel renews your reservation lease and the Watchdog does not mark the process stalled.
- Emit `SourcedClaim` records (`claim` JSONL events) citing exact file paths, commit SHAs, and minimal reproduction commands.
- Publish discoveries immediately to the `FactBus` so competing or dependent subtasks can react or prune early.
