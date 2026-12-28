#!/usr/bin/env python3
# Security invariant: a result is reused only when a hash of everything the check reads is unchanged; anything this file cannot account for gives no key, and no key means run again.
import hashlib
import os
import pathlib
import re
import subprocess
import sys

NOT_RUST = re.compile(r"^(docs/|\.agents/|\.studio/skills/|apps/studio-web/|scripts/ak[^/]*$|[^/]+\.md$)")
NOT_IN_PROGRAM = re.compile(r"^(crates|apps)/[^/]+/tests/|^scripts/")
WEB = ("apps/studio-web/src", "apps/studio-web/public", "apps/studio-web/index.html", "apps/studio-web/package.json",
       "apps/studio-web/package-lock.json", "apps/studio-web/vite.config.ts", "apps/studio-web/tsconfig.json")
SMOKE_FOLDER = re.compile(r"[\w.-]+-smoke\b")
IMPORT = re.compile(r"""(?:from|import)\s*\(?\s*["'](\.{1,2}/[^"']+)["']""")
RISKY = re.compile(r"vault|egress|estop|billing|permission|kernel_store|desktop_gate|release|sign|token|secret|credential|turn_access", re.IGNORECASE)


def run(*cmd, cwd=None):
    return subprocess.run(cmd, capture_output=True, text=True, cwd=cwd, check=True).stdout


def top():
    return pathlib.Path(run("git", "rev-parse", "--show-toplevel").strip())


def digest(rows):
    return hashlib.sha256("\n".join(rows).encode()).hexdigest()


def of_files(root, files):
    rows = []
    for file in sorted(set(files)):
        if file.is_file():
            rows.append(f"{file.relative_to(root)} {hashlib.sha256(file.read_bytes()).hexdigest()}")
    return digest(rows)


def working_files(root, *paths):
    out = run("git", "-c", "core.quotepath=off", "ls-files", "-z", "-co", "--exclude-standard", "--", *paths, cwd=root)
    return [name for name in out.split("\0") if name]


def rust_key(root, commit="HEAD"):
    rows = [line for line in run("git", "-c", "core.quotepath=off", "ls-tree", "-r", commit, cwd=root).splitlines()
            if not NOT_RUST.match(line.split("\t", 1)[1])]
    return digest([run("rustc", "-V").strip(), *rows])


def web_key(root):
    return of_files(root, [root / name for name in working_files(root, *WEB)])


def dist_key(folder):
    return of_files(folder, [f for f in folder.rglob("*") if f.is_file()])


def program_key(root):
    names = [n for n in working_files(root, ".") if not NOT_RUST.match(n) and not NOT_IN_PROGRAM.match(n)]
    return digest([run("rustc", "-V").strip(), of_files(root, [root / n for n in names])])


def smoke_files(root, name):
    traces = root / "docs/traces"
    todo, seen = [traces / f"{name}.mjs"], set()
    while todo:
        file = todo.pop().resolve()
        if file in seen or not file.is_file():
            continue
        seen.add(file)
        if file.suffix not in (".mjs", ".js", ".ts", ".py", ".sh", ".json", ".swift", ".m", ""):
            continue
        text = file.read_text(encoding="utf-8", errors="replace")
        todo += [file.parent / part for part in IMPORT.findall(text)]
        folders = {traces / part for part in SMOKE_FOLDER.findall(text)}
        if file.parent != traces:
            folders.add(file.parent)
        for folder in folders:
            if folder.is_dir() and traces in folder.resolve().parents:
                known = working_files(root, str(folder.relative_to(root)))
                todo += [root / n for n in known if not n.endswith((".md", ".png", ".jpg", ".log"))]
    return seen


def smoke_key(root, name, app):
    if app:
        inside = pathlib.Path(app) / "Contents"
        helpers = inside / "Helpers"
        helpers_digest = of_files(inside, helpers.rglob("*")) if helpers.is_dir() else "none"
        program = [of_files(inside, (inside / "MacOS").rglob("*")), helpers_digest, dist_key(inside / "Resources/web")]
    else:
        program = [program_key(root), web_key(root)]
    env_sig = "|".join(f"{k}={os.environ.get(k, '')}" for k in ("SMOKE_ONLY", "SOAK_SECONDS", "MODEL"))
    return digest([name, env_sig, of_files(root.resolve(), smoke_files(root, name)), *program])


def advise(root, store):
    changed = set(run("git", "-c", "core.quotepath=off", "diff", "--name-only", "--no-renames", "main...HEAD", cwd=root).splitlines())
    changed |= {line[3:] for line in run("git", "-c", "core.quotepath=off", "status", "--porcelain", "-uall", cwd=root).splitlines()}
    rust = sorted(n for n in changed if not NOT_RUST.match(n))
    web = sorted(n for n in changed if n.startswith("apps/studio-web/"))
    tools = sorted(n for n in changed if re.match(r"scripts/ak[^/]*$", n))
    if not changed:
        print("没有改动，什么都不用跑")
        return
    print(f"改动 {len(changed)} 个文件：后端及其他 {len(rust)}，界面 {len(web)}，协作脚本 {len(tools)}，其余是文档、技能和验收脚本")
    if rust:
        print("开发时   fast，加上受影响的冒烟")
        print("合并前   gate 完整跑一次（约 12 到 15 分钟），整个任务只跑这一次")
    elif web:
        print("开发时   web，加上受影响的冒烟，一般 1 到 2 个")
        print("合并前   gate；后端没有变，沿用上次 Rust 结果（约 1 到 2 分钟）")
    elif tools:
        print("开发时   bash scripts/ak_test.sh")
        print("合并前   gate；后端没有变，沿用上次 Rust 结果")
    else:
        print("开发时   rules，不用编译，不用冒烟")
        print("合并前   不用 gate，直接补台账合并")
    risky = [n for n in rust + web if RISKY.search(n)]
    if risky:
        print("高风险   涉及账号、密钥、权限、存储或发布，由未参与实现者按 aks-independent-verify 独立验收，未获委派授权时只标注待验。涉及 " + "、".join(risky[:6]))
    names = {}
    for file in sorted(pathlib.Path(store).glob("*.txt")):
        fields = dict(line.split("=", 1) for line in file.read_text(encoding="utf-8").splitlines() if "=" in line)
        names.setdefault(fields.get("name"), []).append((file.stem, fields))
    for name, rows in names.items():
        if name and not rows[-1][1].get("app") and (root / "docs/traces" / f"{name}.mjs").is_file():
            key = smoke_key(root, name, "")
            for stem, fields in rows:
                if stem == key:
                    print(f"可沿用   冒烟 {name}（{fields.get('at')}，{fields.get('who')}）")


def main():
    what, *rest = sys.argv[1:]
    root = top()
    if what == "rust":
        print(rust_key(root, *rest))
    elif what == "web":
        dist = root / "apps/studio-web/dist"
        print(web_key(root), dist_key(dist) if dist.is_dir() else "none")
    elif what == "smoke":
        print(smoke_key(root, rest[0], rest[1] if len(rest) > 1 else ""))
    elif what == "advise":
        advise(root, rest[0])
    else:
        sys.exit(f"unknown: {what}")


if __name__ == "__main__":
    main()
