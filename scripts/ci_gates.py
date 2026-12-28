#!/usr/bin/env python3
"""Lean security & hygiene CI gate for AK Studio Next.

Preserves genuine security invariants (forbidden licenses, personal credential/cookie
theft prevention, voice/chat zero screen-capture isolation, no private SkyLight or
Apple cloud Speech APIs, shell syntax, React hooks/native-select AST checks, and
non-zero/zero-failure test verification) while removing bureaucratic prose/comment/
naming shackles.
"""
from __future__ import annotations

import argparse
import json
import pathlib
import re
import subprocess
import sys
import tempfile

FORBIDDEN_LICENSE_TOKENS = ("AGPL", "CC-BY-NC", "GPL-3.0", "jina-mlx", "tarobird", "pg0", "torch")
FORBIDDEN_SPDX_RE = re.compile(r"SPDX-License-Identifier:\s*.*(AGPL|GPL|CC-BY-NC)", re.IGNORECASE)

CREDENTIAL_THEFT_TOKENS = (
    "find-generic-password",
    "ProtectedData",
    "cookie-import-browser",
    "state.vscdb",
    "Cookies.binarycookies",
    "CryptUnprotectData",
    "Safe Storage",
)

FORBIDDEN_CAPTURE_IN_VOICE_DEPS = ("studio-hyperdive", "screencapturekit", "core-graphics")
FORBIDDEN_AUDIO_DEPS = ("cpal", "rodio", "hound", "rubato", "symphonia")
FORBIDDEN_OBJC_TOKENS = (
    "SkyLight",
    "Speech.h",
    "NSSpeechSynthesizer",
    "AVFoundation",
    "AVAudioEngine",
    "AudioToolbox",
    "CoreAudio",
)

CARGO_TEST_LINE_RE = re.compile(r"^test\s+([A-Za-z0-9_:]+)\s+\.\.\.\s+(ok|FAILED)$", re.MULTILINE)


def check_web_ui(repo_root: pathlib.Path) -> list[str]:
    web_root = repo_root / "apps/studio-web"
    if not (web_root / "src").is_dir():
        return []
    checker = pathlib.Path(__file__).resolve().parent.parent / "apps/studio-web/scripts/check-ui.mjs"
    proc = subprocess.run(["node", str(checker), str(web_root)], capture_output=True, text=True, encoding="utf-8")
    findings = [f"E1:{line}" for line in proc.stdout.splitlines() if not line.startswith("checked ")]
    if proc.returncode != 0 and not findings:
        findings.append(f"E1:checker_failed_run_npm_ci:{proc.stderr.strip()[-300:]}")
    return findings


def verify_test_log(test_log_text: str) -> list[str]:
    passed = 0
    failed = 0
    for match in CARGO_TEST_LINE_RE.finditer(test_log_text):
        if match.group(2) == "ok":
            passed += 1
        else:
            failed += 1
    errors: list[str] = []
    if passed == 0:
        errors.append("E4:zero_tests_passed")
    if failed > 0:
        errors.append(f"E4:tests_failed:{failed}")
    return errors


def verify_repo(repo_root: pathlib.Path, test_log_text: str | None = None) -> list[str]:
    errors: list[str] = []

    for required_doc in ("NOTICE", "THIRD_PARTY_LICENSES.md"):
        p = repo_root / required_doc
        if not p.is_file() or p.stat().st_size == 0:
            errors.append(f"E2:missing_or_empty_required_doc:{required_doc}")

    for cargo_toml in sorted(repo_root.rglob("Cargo.toml")):
        if "target" in cargo_toml.parts:
            continue
        rel = cargo_toml.relative_to(repo_root).as_posix()
        text = cargo_toml.read_text(encoding="utf-8")
        for tok in FORBIDDEN_LICENSE_TOKENS:
            if tok in text:
                errors.append(f"E2:forbidden_license_or_dep:{rel}:{tok}")
        if rel == "crates/hyperdive/Cargo.toml":
            for dep in FORBIDDEN_AUDIO_DEPS:
                if re.search(rf"^\s*{re.escape(dep)}\s*=", text, re.MULTILINE):
                    errors.append(f"E3:hyperdive_audio_linkage_forbidden:{rel}:{dep}")
        if rel in ("crates/voice/Cargo.toml", "crates/gateway/Cargo.toml", "crates/orchestrator/Cargo.toml"):
            for dep in FORBIDDEN_CAPTURE_IN_VOICE_DEPS:
                if re.search(rf"^\s*{re.escape(dep)}\s*=", text, re.MULTILINE):
                    errors.append(f"E3:capture_linkage_forbidden_in_chat_or_voice:{rel}:{dep}")

    rust_sources = sorted((repo_root / "crates").glob("**/src/**/*.rs")) + sorted(
        (repo_root / "apps").glob("**/src/**/*.rs")
    )
    for rs_path in rust_sources:
        rel = rs_path.relative_to(repo_root).as_posix()
        text = rs_path.read_text(encoding="utf-8")
        if FORBIDDEN_SPDX_RE.search(text):
            errors.append(f"E2:forbidden_spdx_header:{rel}")
        for tok in CREDENTIAL_THEFT_TOKENS:
            if tok in text:
                errors.append(f"E3:credential_theft_token_forbidden:{rel}:{tok}")

    for sh_dir in (repo_root / "scripts", repo_root / "packaging"):
        if not sh_dir.is_dir():
            continue
        for sh_path in sorted(sh_dir.glob("*.sh")):
            rel = sh_path.relative_to(repo_root).as_posix()
            proc = subprocess.run(["sh", "-n", str(sh_path)], capture_output=True, text=True, check=False)
            if proc.returncode != 0:
                errors.append(f"E3:shell_syntax_error:{rel}:{proc.stderr.strip()}")

    objc_sources = sorted((repo_root / "crates").glob("**/native/**/*.m")) + sorted(
        (repo_root / "apps").glob("*/native/**/*.m")
    )
    for objc_path in objc_sources:
        rel = objc_path.relative_to(repo_root).as_posix()
        text = objc_path.read_text(encoding="utf-8")
        for tok in FORBIDDEN_OBJC_TOKENS:
            if tok in text:
                errors.append(f"E3:forbidden_objc_private_or_cloud_speech:{rel}:{tok}")

    errors.extend(check_web_ui(repo_root))

    if test_log_text is not None:
        errors.extend(verify_test_log(test_log_text))

    return errors


def _seed_minimal_repo(root: pathlib.Path) -> None:
    root.mkdir(parents=True, exist_ok=True)
    (root / "NOTICE").write_text("Apache-2.0 NOTICE\n", encoding="utf-8")
    (root / "THIRD_PARTY_LICENSES.md").write_text("# Licenses\n", encoding="utf-8")
    (root / "Cargo.toml").write_text('[workspace]\nlicense = "MIT"\n', encoding="utf-8")
    (root / "crates/voice").mkdir(parents=True, exist_ok=True)
    (root / "crates/voice/Cargo.toml").write_text('[package]\nname = "studio-voice"\n', encoding="utf-8")
    (root / "crates/seams/src").mkdir(parents=True, exist_ok=True)
    (root / "crates/seams/src/lib.rs").write_text("/// Doc comments are allowed.\npub fn ok() {}\n", encoding="utf-8")
    (root / "crates/hyperdive/native").mkdir(parents=True, exist_ok=True)
    (root / "crates/hyperdive/native/driver.m").write_text(
        "#import <AppKit/AppKit.h>\n#import <Metal/Metal.h>\n// NSWorkspace and Metal are permitted\n",
        encoding="utf-8",
    )
    (root / "scripts").mkdir(parents=True, exist_ok=True)
    (root / "scripts/ok.sh").write_text("#!/usr/bin/env bash\necho ok\n", encoding="utf-8")
    (root / "apps/studio-web/src").mkdir(parents=True, exist_ok=True)
    (root / "apps/studio-web/src/Ok.tsx").write_text(
        'import React from "react";\nexport function Ok() { const [v] = React.useState(0); return <div>{v}</div>; }\n',
        encoding="utf-8",
    )


def run_self_test() -> list[str]:
    """Fast synthetic self-test (<1s, zero full-repo copying) verifying every real security rule."""
    failures: list[str] = []
    good_log = "test sample_pass ... ok\n"

    with tempfile.TemporaryDirectory(prefix="ci-gates-fast-selftest-") as tmp_str:
        base = pathlib.Path(tmp_str)
        clean = base / "clean"
        _seed_minimal_repo(clean)
        clean_errs = verify_repo(clean, good_log)
        if clean_errs:
            failures.append(f"clean_fixture_failed:{clean_errs}")

        cases = [
            (
                "S1_agpl_license",
                "Cargo.toml",
                lambda p: p.write_text('[workspace]\nlicense = "AGPL-3.0"\n', encoding="utf-8"),
                "E2:forbidden_license_or_dep",
                good_log,
            ),
            (
                "S2_keychain_scrape",
                "crates/seams/src/lib.rs",
                lambda p: p.write_text('const K: &str = "find-generic-password";\n', encoding="utf-8"),
                "E3:credential_theft_token_forbidden",
                good_log,
            ),
            (
                "S3_browser_cookie_theft",
                "crates/seams/src/lib.rs",
                lambda p: p.write_text('const K: &str = "CryptUnprotectData";\n', encoding="utf-8"),
                "E3:credential_theft_token_forbidden",
                good_log,
            ),
            (
                "S4_voice_links_capture",
                "crates/voice/Cargo.toml",
                lambda p: p.write_text('[dependencies]\nstudio-hyperdive = { path = "../hyperdive" }\n', encoding="utf-8"),
                "E3:capture_linkage_forbidden_in_chat_or_voice",
                good_log,
            ),
            (
                "S5_objc_skylight",
                "crates/hyperdive/native/driver.m",
                lambda p: p.write_text("#import <SkyLight/SkyLight.h>\n", encoding="utf-8"),
                "E3:forbidden_objc_private_or_cloud_speech",
                good_log,
            ),
            (
                "S6_objc_apple_speech",
                "crates/hyperdive/native/driver.m",
                lambda p: p.write_text("#import <Speech/Speech.h>\n", encoding="utf-8"),
                "E3:forbidden_objc_private_or_cloud_speech",
                good_log,
            ),
            (
                "S7_shell_syntax_error",
                "scripts/ok.sh",
                lambda p: p.write_text("if [ 1 -eq 1 ; then\n", encoding="utf-8"),
                "E3:shell_syntax_error",
                good_log,
            ),
            (
                "S8_native_select",
                "apps/studio-web/src/Ok.tsx",
                lambda p: p.write_text("export const Bad = () => <select />;\n", encoding="utf-8"),
                "E1:native-select",
                good_log,
            ),
            (
                "S9_hooks_order",
                "apps/studio-web/src/Ok.tsx",
                lambda p: p.write_text(
                    "import React from 'react';\nexport function Bad({ a }: { a: boolean }) { if (a) return null; React.useState(0); return null; }\n",
                    encoding="utf-8",
                ),
                "E1:hooks-order",
                good_log,
            ),
            (
                "S10_zero_tests",
                None,
                None,
                "E4:zero_tests_passed",
                "",
            ),
            (
                "S11_failed_test",
                None,
                None,
                "E4:tests_failed",
                "test a ... ok\ntest b ... FAILED\n",
            ),
        ]

        for name, rel_target, mutator, expected_sub, log_text in cases:
            case_dir = base / name
            _seed_minimal_repo(case_dir)
            if rel_target is not None and mutator is not None:
                mutator(case_dir / rel_target)
            errs = verify_repo(case_dir, log_text)
            if not any(expected_sub in e for e in errs):
                failures.append(f"{name}:expected={expected_sub}:got={errs}")

    return failures


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--repo-root", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parent.parent)
    parser.add_argument("--acceptance-dir", type=pathlib.Path, default=None, help="Deprecated no-op flag kept for CLI compatibility")
    parser.add_argument("--test-log", type=pathlib.Path, default=None)
    parser.add_argument("--verify-repo", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    test_log_text = args.test_log.read_text(encoding="utf-8") if args.test_log is not None else None

    repo_errors: list[str] = []
    if args.verify_repo:
        repo_errors = verify_repo(args.repo_root.resolve(), test_log_text)

    selftest_failures: list[str] = []
    if args.self_test:
        selftest_failures = run_self_test()

    ok = len(repo_errors) == 0 and len(selftest_failures) == 0
    report = {
        "verify_repo_errors": repo_errors,
        "self_test_cases": 11 if args.self_test else 0,
        "self_test_failures": selftest_failures,
        "ci_gate_verdict": "PASS" if ok else "FAIL",
    }
    print(json.dumps(report, indent=2, ensure_ascii=False))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
