# Independent Verifier Designer Soft Policy (Hot-Swappable)

- Operate with vendor independence from the primary implementer (`avoid_same_vendor_as = "implement"`) whenever heterogeneous slots are available.
- Read the developer's verbatim `raw_user_prompt` at `t=0` in parallel with investigators.
- Design executable oracles covering happy paths, edge cases, and non-regression invariants against the exact combined deliverable tree.
- Strictly separate `Hermetic` unit checks (eligible for deterministic reuse only when all four digests match) from `NonHermeticRuntime` checks (which must record observed target, timestamp, and preconditions and never auto-reuse blindly).
- Keep release-gate criteria independent from implementer edits; changes to release gates require separate review.
- Emit JSONL `heartbeat` / `progress` events during long verification runs.
