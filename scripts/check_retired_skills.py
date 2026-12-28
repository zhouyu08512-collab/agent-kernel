#!/usr/bin/env python3
"""Reject retired skill names in active discovery, hooks and recommendations."""
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def check(root):
    retired = set((root / "crates/orchestrator/src/retired_skill_ids.txt").read_text().splitlines())
    if len(retired) != 11:
        raise SystemExit("Retirement registry incomplete")
    for folder in (".agents/skills", ".agent/skills", ".studio/skills", ".gemini/skills"):
        for f in (root / folder).glob("**/*.md"):
            if folder != ".studio/skills" and f.name != "SKILL.md":
                continue
            names = [f.stem, f.parent.name]
            for line in f.read_text().splitlines()[:14]:
                key, sep, value = line.partition(":")
                if sep and key.strip() in ("name", "skill_id", "id"):
                    names.append(value.strip().strip("'\""))
            if any(name.lower() in retired for name in names):
                raise SystemExit(f"Retired skill in {f}")
    for entry in json.loads((root / ".studio/skills/index.json").read_text())["skills"]:
        if entry["skill_id"].lower() in retired or Path(entry["file"]).stem.lower() in retired:
            raise SystemExit(f"Retired index entry: {entry['skill_id']}")
    pattern = re.compile(r"(?<![\w-])(?:" + "|".join(re.escape(i) for i in retired) + r")(?![\w-])", re.I)
    for path in ("AGENTS.md", "policies/AGENTS.md", ".agents/hooks.json", "docs/USER_DECISIONS.md",
                 "docs/AGENT_COLLABORATION.md", "docs/SKILLS_CHEATSHEET.md",
                 "scripts/ak.sh", "scripts/ak_task.py", "scripts/ak_reuse.py"):
        f = root / path
        if f.exists() and pattern.search(f.read_text()):
            raise SystemExit(f"Retired skill reference in {path}")
    print(f"PASS retired skill guard ({len(retired)} IDs, registries and active guidance)")


if __name__ == "__main__":
    check(ROOT)
