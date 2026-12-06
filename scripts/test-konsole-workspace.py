"""Verify live Konsole directory titles using only disposable projects/CLIs.

Linux desktop only; requires Konsole and qdbus6. No user profile, real chat,
provider login, model, or existing terminal window is opened or modified.
Use --expect-stale with a previous binary to reproduce the original bug.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time


def wait_for(predicate, description, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError(description)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--expect-stale", action="store_true")
    parser.add_argument("--route", choices=("direct", "shell"), default="direct")
    args = parser.parse_args()
    binary = args.binary.resolve()
    konsole, qdbus = shutil.which("konsole"), shutil.which("qdbus6")
    assert sys.platform == "linux" and konsole and qdbus, "Linux desktop, Konsole and qdbus6 required"

    with tempfile.TemporaryDirectory(prefix="ash-konsole-workspace-") as temporary:
        root = Path(temporary).resolve()
        original, selected = root / "InitialProject", root / "Selected café #1 % [draft]"
        bin_dir, codex, antigravity = root / "bin", root / "codex", root / "antigravity"
        for path in (original, selected, bin_dir, codex, antigravity / "conversations"):
            path.mkdir(parents=True)
        (codex / "chat.jsonl").write_text(json.dumps({"type": "session_meta", "payload": {
            "id": "codex-chat", "cwd": str(selected), "timestamp": "2026-12-06T12:00:00Z"
        }}) + "\n")
        with sqlite3.connect(antigravity / "conversation_summaries.db") as db:
            db.execute("CREATE TABLE conversation_summaries (conversation_id TEXT, title TEXT, preview TEXT, last_modified_time TEXT, workspace_uris TEXT)")
            db.execute("INSERT INTO conversation_summaries VALUES (?,?,?,?,?)", (
                "ag-chat", "Disposable title test", "No real model", "2026-12-06T12:00:00Z", json.dumps([selected.as_uri()])))
        with sqlite3.connect(antigravity / "conversations/ag-chat.db") as db:
            db.execute("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_payload BLOB)")
        selector = bin_dir / "fzf"
        selector.write_text("#!/bin/sh\nprintf '\\nenter\\nS:%s:%s\\n' \"$TEST_PROVIDER\" \"$TEST_SESSION\"\n")
        selector.chmod(0o755)
        for name in ("codex", "agy"):
            native = bin_dir / name
            native.write_text(f"#!{sys.executable}\n" + r'''
import json, os, pathlib, sys, time
# The old hub passed Codex --cd without changing its own directory. Simulate
# the native CLI honoring that argument so the baseline isolates the header bug.
if "--cd" in sys.argv:
    os.chdir(sys.argv[sys.argv.index("--cd") + 1])
record = pathlib.Path(os.environ["TEST_RECORD"])
temporary = record.with_suffix(".tmp")
temporary.write_text(json.dumps({"native": os.getcwd(), "hub": os.readlink(f"/proc/{os.getppid()}/cwd")}))
temporary.replace(record)
deadline = time.monotonic() + 30
while not pathlib.Path(os.environ["TEST_RELEASE"]).exists() and time.monotonic() < deadline:
    time.sleep(0.02)
''')
            native.chmod(0o755)
        driver = root / "driver.py"
        driver.write_text(r'''
import json, os, pathlib, subprocess, sys, time
original = pathlib.Path.cwd()
# Seed the terminal's reported directory, as shell integration does at a prompt.
sys.stdout.write("\x1b]7;" + original.as_uri() + "\x1b\\")
sys.stdout.flush()
if os.environ["TEST_ROUTE"] == "shell":
    # The same handoff as already-installed wrappers: select, cd, resume ID only.
    result = subprocess.check_output([os.environ["TEST_BINARY"], os.environ["TEST_PROVIDER"], "__select"], text=True)
    project, identity = result.rstrip("\r\n").split("\t", 1)
    os.chdir(project)
    command = [os.environ["TEST_BINARY"], os.environ["TEST_PROVIDER"], "--resume", identity]
else:
    command = [os.environ["TEST_BINARY"], os.environ["TEST_PROVIDER"], "browse"]
status = subprocess.run(command).returncode
returned = pathlib.Path(os.environ["TEST_RETURNED"])
temporary = returned.with_suffix(".tmp")
temporary.write_text(json.dumps({"status": status, "cwd": os.getcwd()}))
temporary.replace(returned)
deadline = time.monotonic() + 30
while not pathlib.Path(os.environ["TEST_FINISH"]).exists() and time.monotonic() < deadline:
    time.sleep(0.02)
''')

        for provider, identity in (("codex", "codex-chat"), ("antigravity", "ag-chat")):
            record, release, returned, finish = (root / f"{provider}-{suffix}" for suffix in ("record", "release", "returned", "finish"))
            env = dict(os.environ, PATH=str(bin_dir) + os.pathsep + os.environ.get("PATH", ""),
                       AGENT_SESSION_HUB_NO_UPDATE_CHECK="1", TEST_BINARY=str(binary),
                       TEST_PROVIDER=provider, TEST_SESSION=identity, TEST_RECORD=str(record), TEST_ROUTE=args.route,
                       TEST_RELEASE=str(release), TEST_RETURNED=str(returned), TEST_FINISH=str(finish),
                       CODEX_SESSION_HUB_SESSION_ROOT=str(codex),
                       CODEX_SESSION_HUB_ANTIGRAVITY_SESSION_ROOT=str(antigravity),
                       CODEX_SESSION_HUB_CONFIG_ROOT=str(root / "hub-config"),
                       CODEX_SESSION_HUB_CACHE_ROOT=str(root / "hub-cache"),
                       XDG_CONFIG_HOME=str(root / "desktop-config"), XDG_DATA_HOME=str(root / "desktop-data"),
                       XDG_STATE_HOME=str(root / "desktop-state"), TERM="xterm-256color")
            process = subprocess.Popen([konsole, "--separate", "--builtin-profile", "--workdir", str(original),
                                        "-p", "LocalTabTitleFormat=[TEST] %d : %n", "-e", sys.executable, str(driver)],
                                       env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            service = f"org.kde.konsole-{process.pid}"

            def title():
                result = subprocess.run([qdbus, service, "/Sessions/1", "org.kde.konsole.Session.title", "1"],
                                        capture_output=True, text=True, timeout=3)
                return result.stdout.strip() if result.returncode == 0 else ""

            def title_containing(text):
                value = title()
                return value if text in value else ""

            try:
                wait_for(record.exists, "Disposable native CLI did not start")
                data = json.loads(record.read_text())
                assert data["native"] == str(selected), data
                expected_hub = original if args.expect_stale and args.route == "direct" else selected
                assert data["hub"] == str(expected_hub), data
                expected_title = original.name if args.expect_stale else selected.name
                observed = wait_for(lambda: title_containing(expected_title), "Konsole title did not show the expected directory")
                assert observed.startswith("[TEST] "), observed
                print(f"PASS: {provider} {args.route} live header {'reproduces stale directory' if args.expect_stale else 'matches selected workspace'}; native and hub cwd checked")
                release.touch()
                wait_for(returned.exists, "Hub did not finish")
                state = json.loads(returned.read_text())
                parent = selected if args.route == "shell" else original
                assert state == {"status": 0, "cwd": str(parent)}, state
                after = original if args.expect_stale else parent
                wait_for(lambda: after.name in title(), "Returned terminal directory does not match the parent shell")
                print(f"PASS: {provider} {args.route} return directory checked")
            finally:
                release.touch()
                finish.touch()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.terminate()  # Only this test's owned Konsole process.
                    process.wait(timeout=5)
                process.stderr.close()


if __name__ == "__main__":
    main()
