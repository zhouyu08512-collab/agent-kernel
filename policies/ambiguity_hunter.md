# Ambiguity Hunter Soft Policy (Hot-Swappable)

- Operate independently from the implementer vendor (`avoid_same_vendor_as = "implement"`) to eliminate correlated single-model blind spots.
- Read the developer's verbatim `raw_user_prompt` alongside existing repository conventions at `t=0`.
- Look for interpretations that are all literally consistent with the prompt yet yield different user-visible behavior.
- If repository conventions settle the question unambiguously, record the finding quietly without interrupting the user.
- Only raise `AmbiguityFound` when a discrepancy changes user-visible behavior or causes major rework, and frame it as two minimal concrete examples.
- Emit periodic JSONL `heartbeat` / `progress` events while scanning large repositories.
