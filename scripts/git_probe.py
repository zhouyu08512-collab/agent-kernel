#!/usr/bin/env python3
from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import re
import stat
import subprocess
import sys
import tempfile

IGNORED_DIRS = frozenset({".git", "target", "__pycache__", "node_modules"})
IGNORED_FILES = frozenset({".DS_Store"})
CARGO_RESULT_RE = re.compile(
    r"test result:\s+(ok|FAILED)\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;\s+(\d+)\s+ignored;"
)


def fingerprint_worktree(root: pathlib.Path) -> tuple[str, int]:
    # OS-INVARIANT: O_NOFOLLOW raw-byte hashing prevents symlink escape and mtime spoofing.
    hasher = hashlib.sha256()
    count = 0
    open_flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)

    for dirpath, dirnames, filenames in os.walk(root, topdown=True, followlinks=False):
        kept_dirs: list[str] = []
        for d in sorted(dirnames):
            if d in IGNORED_DIRS:
                continue
            full_dir = os.path.join(dirpath, d)
            rel_dir = os.path.relpath(full_dir, root).replace(os.sep, "/")
            if os.path.islink(full_dir):
                target = os.readlink(full_dir)
                hasher.update(b"LD\x00" + rel_dir.encode("utf-8") + b"\x00" + target.encode("utf-8") + b"\x00")
                count += 1
            else:
                kept_dirs.append(d)
        dirnames[:] = kept_dirs

        for fname in sorted(filenames):
            if fname in IGNORED_FILES or fname.endswith(".pyc"):
                continue
            full_path = os.path.join(dirpath, fname)
            rel_path = os.path.relpath(full_path, root).replace(os.sep, "/")
            st = os.lstat(full_path)
            if stat.S_ISLNK(st.st_mode):
                target = os.readlink(full_path)
                hasher.update(b"LF\x00" + rel_path.encode("utf-8") + b"\x00" + target.encode("utf-8") + b"\x00")
                count += 1
            elif stat.S_ISREG(st.st_mode):
                fd = os.open(full_path, open_flags)
                try:
                    chunks: list[bytes] = []
                    while True:
                        buf = os.read(fd, 65536)
                        if not buf:
                            break
                        chunks.append(buf)
                    raw = b"".join(chunks)
                finally:
                    os.close(fd)
                mode_str = f"{stat.S_IMODE(st.st_mode):o}".encode("ascii")
                hasher.update(
                    b"F\x00" + rel_path.encode("utf-8") + b"\x00" + mode_str + b"\x00" + raw + b"\x00"
                )
                count += 1

    return hasher.hexdigest(), count


def parse_cargo_test_totals(output_text: str) -> tuple[int, int, int, int]:
    summaries = 0
    passed = 0
    failed = 0
    ignored = 0
    for match in CARGO_RESULT_RE.finditer(output_text):
        summaries += 1
        passed += int(match.group(2))
        failed += int(match.group(3))
        ignored += int(match.group(4))
    return summaries, passed, failed, ignored


def run_probed_command(
    root: pathlib.Path,
    cmd: list[str],
    require_tests: bool,
    test_log: pathlib.Path | None,
) -> tuple[int, dict[str, object]]:
    before_sha, before_count = fingerprint_worktree(root)
    proc = subprocess.run(
        cmd,
        cwd=str(root),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    output_text = proc.stdout or ""
    if test_log is not None:
        test_log.write_text(output_text, encoding="utf-8")
    sys.stdout.write(output_text)
    sys.stdout.flush()

    after_sha, after_count = fingerprint_worktree(root)
    summaries, passed, failed, ignored = parse_cargo_test_totals(output_text)

    verdict = "PASS"
    exit_code = 0
    if before_sha != after_sha or before_count != after_count:
        verdict = "STALE_WORKTREE_DURING_TEST"
        exit_code = 3
    elif proc.returncode != 0:
        verdict = "COMMAND_FAILED"
        exit_code = proc.returncode
    elif require_tests and (summaries == 0 or passed == 0):
        verdict = "ZERO_RUN_REJECTED"
        exit_code = 2
    elif require_tests and failed > 0:
        verdict = "TEST_FAILED"
        exit_code = 1

    receipt: dict[str, object] = {
        "verdict": verdict,
        "before_sha256": before_sha,
        "after_sha256": after_sha,
        "files_hashed_before": before_count,
        "files_hashed_after": after_count,
        "test_summaries": summaries,
        "tests_passed": passed,
        "tests_failed": failed,
        "tests_ignored": ignored,
        "command_exit_code": proc.returncode,
    }
    return exit_code, receipt


def run_self_test() -> int:
    with tempfile.TemporaryDirectory(prefix="git-probe-selftest-") as tmp:
        root = pathlib.Path(tmp) / "repo"
        outside = pathlib.Path(tmp) / "outside_secret.txt"
        root.mkdir()
        (root / "sample.txt").write_text("v1\n", encoding="utf-8")
        outside.write_text("do-not-follow\n", encoding="utf-8")
        os.symlink(str(outside), str(root / "escape_link"))

        code_ok, rec_ok = run_probed_command(
            root,
            [sys.executable, "-c", "print('test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out')"],
            require_tests=True,
            test_log=None,
        )
        assert code_ok == 0 and rec_ok["verdict"] == "PASS", rec_ok

        code_zero, rec_zero = run_probed_command(
            root,
            [sys.executable, "-c", "print('test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out')"],
            require_tests=True,
            test_log=None,
        )
        assert code_zero == 2 and rec_zero["verdict"] == "ZERO_RUN_REJECTED", rec_zero

        code_stale, rec_stale = run_probed_command(
            root,
            [
                sys.executable,
                "-c",
                "import pathlib; pathlib.Path('sample.txt').write_text('mutated\\n'); "
                "print('test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out')",
            ],
            require_tests=True,
            test_log=None,
        )
        assert code_stale == 3 and rec_stale["verdict"] == "STALE_WORKTREE_DURING_TEST", rec_stale

        sha_before, _ = fingerprint_worktree(root)
        outside.write_text("outside-changed-must-not-change-link-fingerprint\n", encoding="utf-8")
        sha_after, _ = fingerprint_worktree(root)
        assert sha_before == sha_after, "O_NOFOLLOW_BROKEN"

    print(json.dumps({"git_probe_self_test": "PASS", "cases": 4}, ensure_ascii=False))
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parent.parent)
    parser.add_argument("--test-log", type=pathlib.Path, default=None)
    parser.add_argument("--require-tests", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("cmd", nargs=argparse.REMAINDER)
    args = parser.parse_args()

    if args.self_test:
        return run_self_test()

    cmd = list(args.cmd)
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        parser.error("missing command after --")

    auto_require = args.require_tests or (cmd[0] == "cargo" and "test" in cmd[1:])
    exit_code, receipt = run_probed_command(args.root.resolve(), cmd, auto_require, args.test_log)
    print("\n=== GIT_PROBE_RECEIPT ===")
    print(json.dumps(receipt, indent=2, ensure_ascii=False))
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
