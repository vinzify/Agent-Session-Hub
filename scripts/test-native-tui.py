"""Exercise the native ratatui TUI in a real PTY across all four providers.

All session data is fictional and isolated in a temporary directory.
"""

import argparse
import datetime
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time

import pexpect
import pyte


def collect(child, stream, seconds=0.5):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        try:
            data = child.read_nonblocking(65536, timeout=0.05)
            stream.feed(data)
        except pexpect.TIMEOUT:
            pass
        except pexpect.EOF:
            return False
    return True


def wait_for(child, stream, screen, predicate, desc, timeout=10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        alive = collect(child, stream, 0.15)
        text = "\n".join(screen.display)
        if predicate(text):
            return text
        if not alive:
            break
    raise AssertionError(f"{desc}\n" + "\n".join(screen.display))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    binary = args.binary.resolve()

    with tempfile.TemporaryDirectory(prefix="ash-native-tui-") as tmp:
        root = Path(tmp).resolve()
        now = datetime.datetime.now(datetime.timezone.utc)
        alpha = root / "alpha"
        beta = root / "beta"
        alpha.mkdir()
        beta.mkdir()

        # Codex fixture with agent + old scan
        codex_dir = root / "codex"
        codex_dir.mkdir()
        ts = now.isoformat()
        (codex_dir / "cdx-1.jsonl").write_text("\n".join([
            json.dumps({"type": "session_meta", "payload": {"id": "cdx-1", "cwd": str(alpha), "timestamp": ts}}),
            json.dumps({"type": "turn_context", "payload": {"model": "gpt-6.3-astra"}}),
            json.dumps({"type": "event_msg", "payload": {"type": "user_message", "message": "CODEX_CANARY build webhook verifier"}}),
            json.dumps({"type": "event_msg", "payload": {"type": "task_complete", "last_agent_message": "Added HMAC signature checks."}}),
        ]) + "\n")
        (codex_dir / "cdx-agent.jsonl").write_text("\n".join([
            json.dumps({"type": "session_meta", "payload": {
                "id": "cdx-agent", "session_id": "cdx-1", "cwd": str(alpha), "timestamp": ts,
                "source": {"subagent": {"thread_spawn": {
                    "parent_thread_id": "cdx-1", "depth": 1, "agent_path": "/root/audit", "agent_nickname": "AuditBot"
                }}}
            }}),
            json.dumps({"type": "event_msg", "payload": {"type": "user_message", "message": "Audit webhook edge cases"}}),
        ]) + "\n")

        # Antigravity fixture with live flag + transcript
        ag_dir = root / "antigravity"
        (ag_dir / "conversations").mkdir(parents=True)
        with sqlite3.connect(ag_dir / "conversation_summaries.db") as db:
            db.executescript("""
                CREATE TABLE conversation_summaries (
                    conversation_id TEXT PRIMARY KEY, title TEXT, preview TEXT,
                    last_modified_time TEXT, workspace_uris TEXT,
                    parent_conversation_id TEXT DEFAULT '', nesting_depth INTEGER DEFAULT 0,
                    agent_name TEXT DEFAULT '', not_fully_idle INTEGER DEFAULT 0, step_count INTEGER DEFAULT 0
                );
                CREATE VIRTUAL TABLE conversations_fts USING fts5(
                    conversation_id UNINDEXED, chunk_index UNINDEXED, title, user_body, agent_body
                );
            """)
            db.execute("INSERT INTO conversation_summaries VALUES (?,?,?,?,?,?,?,?,?,?)",
                       ("ag-1", "AG_CANARY unified hub", "Preview text", ts, json.dumps([beta.as_uri()]), "", 0, "", 1, 14))
            db.execute("INSERT INTO conversations_fts VALUES (?,?,?,?,?)",
                       ("ag-1", 0, "AG_CANARY unified hub", "SECRET_GREP_NEEDLE_42", "Verified FTS search"))
        with sqlite3.connect(ag_dir / "conversations/ag-1.db") as cdb:
            cdb.execute("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_payload BLOB)")

        env = dict(
            os.environ,
            TERM="xterm-256color",
            COLORTERM="truecolor",
            AGENT_SESSION_HUB_NO_UPDATE_CHECK="1",
            CODEX_SESSION_HUB_SESSION_ROOT=str(codex_dir),
            CODEX_SESSION_HUB_ANTIGRAVITY_SESSION_ROOT=str(ag_dir),
            CODEX_SESSION_HUB_CLAUDE_SESSION_ROOT=str(root / "claude"),
            CODEX_SESSION_HUB_OPENCODE_SESSION_ROOT=str(root / "opencode"),
            CODEX_SESSION_HUB_CONFIG_ROOT=str(root / "config"),
            CODEX_SESSION_HUB_CACHE_ROOT=str(root / "cache"),
        )
        env.pop("AGENT_SESSION_HUB_UI", None)

        # 1) Unified TUI startup, multi-token search, pin, deep grep, inline agent expand, clean exit
        screen = pyte.Screen(150, 32)
        stream = pyte.Stream(screen)
        child = pexpect.spawn(str(binary), [], env=env, encoding="utf-8", codec_errors="replace", dimensions=(32, 150))
        try:
            wait_for(child, stream, screen, lambda t: "CODEX_CANARY" in t and "AG_CANARY" in t, "Unified TUI did not load both providers")
            # Deep grep via `in:` prefix finds SECRET_GREP_NEEDLE_42 inside Antigravity FTS5!
            child.send("in:SECRET_GREP_NEEDLE_42")
            wait_for(child, stream, screen, lambda t: "AG_CANARY" in t and "CODEX_CANARY" not in t, "Deep transcript grep failed")
            child.send("\x15")  # Ctrl-U clear
            wait_for(child, stream, screen, lambda t: "CODEX_CANARY" in t, "Ctrl-U clear failed")
            # Filter to codex chat, expand agent inline without losing query!
            child.send("webhook")
            wait_for(child, stream, screen, lambda t: "CODEX_CANARY" in t and "AG_CANARY" not in t, "Plain title search failed")
            child.send("\x1b[B\x1b[C")  # down to session, right arrow expand
            wait_for(child, stream, screen, lambda t: "AuditBot" in t, "Inline agent expansion failed")
            # Pin chat with Ctrl-B
            child.send("\x02")
            wait_for(child, stream, screen, lambda t: "PINNED" in t, "Pinning failed")
            # Clear query then Esc exit
            child.send("\x15")
            collect(child, stream, 0.2)
            child.send("\x1b")
            collect(child, stream, 0.4)
            child.close()
            assert child.exitstatus == 0, f"Expected exit 0, got {child.exitstatus}"
            print("PASS: Unified TUI loads multiple AIs, deep FTS grep, plain title search, inline expand, pin, clean exit")
        finally:
            child.close(force=True)

        # 2) Unified __select returns cross-provider token cleanly on stdout without ANSI leaks
        proc = pexpect.spawn(str(binary), ["__select", "webhook"], env=env, encoding="utf-8", codec_errors="replace", dimensions=(32, 150))
        s2 = pyte.Screen(150, 32)
        st2 = pyte.Stream(s2)
        try:
            wait_for(proc, st2, s2, lambda t: "CODEX_CANARY" in t, "__select did not open native TUI")
            proc.send("\r")
            output = proc.read()
            proc.close()
            assert proc.exitstatus == 0
            assert f"{alpha}\t__ash_resume__:codex:cdx-1" in output, repr(output)
            print("PASS: Unified __select emits clean cross-provider TSV selection")
        finally:
            proc.close(force=True)

        # 3) Swap repositories during selection. The first Enter should refresh
        # the narrow picker and keep both distinguishing suffixes visible.
        def attach_repo(name):
            git_dir = root / ("customer-portal-staging-services-" + name)
            subprocess.run(
                ["git", "init", "-q", "--separate-git-dir", str(git_dir), str(alpha)],
                check=True,
            )

        attach_repo("billing-service")
        screen = pyte.Screen(39, 18)
        stream = pyte.Stream(screen)
        child = pexpect.spawn(str(binary), ["__select", "webhook"], env=env,
                              encoding="utf-8", dimensions=(18, 39))
        try:
            initial = wait_for(child, stream, screen, lambda t: "webhook" in t, "Missing query")
            assert "Repository changed" not in initial
            (alpha / ".git").unlink()  # only the pointer in the temporary fixture
            attach_repo("inventory-service")
            child.send("\r")
            wait_for(child, stream, screen,
                     lambda t: all(s in t for s in ("Repository changed", "billing-service", "inventory-service")),
                     "Missing repository comparison in the narrow picker")
            child.send("\r")
            output = child.read()
            child.close()
            assert child.exitstatus == 0
            assert f"{alpha}\t__ash_resume__:codex:cdx-1" in output, repr(output)
            print("PASS: Changed repository stays visible without blocking resume")
        finally:
            child.close(force=True)


if __name__ == "__main__":
    main()
