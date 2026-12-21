"""Capture real native TUI screens with fictional sessions for the public README.

Build with `cargo build --release`, then run:
uv run --with pillow --with pexpect --with pyte python scripts/capture-demo.py
"""

import datetime
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time

import pexpect
from PIL import Image, ImageDraw, ImageFont
import pyte


ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target/release/agent-session-hub"
DESTINATION = ROOT / "docs/images"
FONT_PATH = subprocess.check_output(
    ["fc-match", "-f", "%{file}", "monospace"], text=True
).strip()
FONT = ImageFont.truetype(FONT_PATH, 15)
CELL_WIDTH = round(FONT.getlength("M"))
CELL_HEIGHT = 22
COLORS = {
    "black": "#0f172a", "red": "#f87171", "green": "#4ade80",
    "brown": "#fbbf24", "blue": "#60a5fa", "magenta": "#c4b5fd",
    "cyan": "#67e8f9", "white": "#f1f5f9", "default": "#e2e8f0",
}


def color(value, default):
    if value == "default":
        return default
    if isinstance(value, str) and len(value) == 6:
        try:
            int(value, 16)
            return f"#{value}"
        except ValueError:
            pass
    return COLORS.get(value, default)


def save_screen(screen, command, filename):
    padding, top = 18, 52
    image = Image.new(
        "RGB",
        (screen.columns * CELL_WIDTH + padding * 2,
         screen.lines * CELL_HEIGHT + top + padding),
        "#0b111d",
    )
    draw = ImageDraw.Draw(image)
    draw.rounded_rectangle(
        (1, 1, image.width - 2, image.height - 2),
        radius=12, outline="#334155", width=1,
    )
    for index, fill in enumerate(["#f87171", "#fbbf24", "#4ade80"]):
        draw.ellipse((20 + index * 20, 18, 31 + index * 20, 29), fill=fill)
    draw.text((96, 15), command, font=FONT, fill="#94a3b8")
    draw.line((1, 44, image.width - 2, 44), fill="#1e293b")
    for row in range(screen.lines):
        for column in range(screen.columns):
            cell = screen.buffer[row][column]
            x, y = padding + column * CELL_WIDTH, top + row * CELL_HEIGHT
            fg, bg = color(cell.fg, "#e2e8f0"), color(cell.bg, "#0b111d")
            if cell.reverse:
                fg, bg = bg, fg
            if cell.bg != "default" or cell.reverse:
                draw.rectangle((x, y, x + CELL_WIDTH, y + CELL_HEIGHT), fill=bg)
            if cell.data and cell.data != " ":
                draw.text((x, y), cell.data, font=FONT, fill=fg)
    image.save(DESTINATION / filename, optimize=True)


def collect(child, stream, seconds=0.6):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        try:
            stream.feed(child.read_nonblocking(65536, timeout=0.05))
        except pexpect.TIMEOUT:
            pass
        except pexpect.EOF:
            break


def main():
    DESTINATION.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="ash-demo-") as temporary:
        root = Path(temporary)
        now = datetime.datetime.now(datetime.timezone.utc)
        atlas, orbit, pulse = root / "atlas", root / "orbit", root / "pulse"
        for d in (atlas, orbit, pulse):
            d.mkdir()
            subprocess.run(["git", "-C", str(d), "init", "-b", "main"],
                           check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        codex_dir = root / "codex"
        codex_dir.mkdir()

        def add_codex(sid, proj, user_msg, asst_msg, mib, mins_ago, model="gpt-5.4", parent=None, nick=None):
            ts = now - datetime.timedelta(minutes=mins_ago)
            payload = {"id": sid, "cwd": str(proj), "timestamp": ts.isoformat()}
            if parent:
                payload.update(session_id=parent, source={"subagent": {"thread_spawn": {
                    "parent_thread_id": parent, "depth": 1,
                    "agent_path": f"/root/{nick.lower()}", "agent_nickname": nick,
                }}})
            entries = [
                {"type": "session_meta", "payload": payload},
                {"type": "turn_context", "payload": {"model": model}},
                {"type": "event_msg", "payload": {"type": "user_message", "message": user_msg}},
                {"type": "event_msg", "payload": {"type": "task_complete", "last_agent_message": asst_msg}},
            ]
            path = codex_dir / f"{sid}.jsonl"
            with path.open("w") as handle:
                handle.write("\n".join(json.dumps(e) for e in entries) + "\n")
                handle.truncate(max(handle.tell(), int(mib * 1024 * 1024)))
            os.utime(path, (ts.timestamp(), ts.timestamp()))

        add_codex("atlas-auth", atlas, "Add passkey sign-in and account recovery flows",
                  "Implemented WebAuthn passkeys with fallback recovery codes and full test coverage.", 18.4, 24)
        add_codex("atlas-review", atlas, "Review recovery edge cases", "Verified replay protection.", 6.2, 22, parent="atlas-auth", nick="Reviewer")
        add_codex("atlas-tests", atlas, "Fuzz registration parser", "Zero failures across 50k inputs.", 4.1, 20, parent="atlas-auth", nick="Tester")
        add_codex("orbit-wal", orbit, "Refactor SQLite WAL checkpoint scheduler",
                  "Moved checkpoints to idle intervals with bounded busy timeout.", 9.2, 2 * 24 * 60)
        add_codex("old-agent", orbit, "Check compatibility with previous versions", "Verified.", 28.0, 45 * 24 * 60, parent="orbit-wal", nick="Compatibility")
        scan = "/tmp/codex-security-scans-demo/dependency/scan-2026-09-12/output"
        add_codex("scan-root", scan, "Review dependency input handling", "No critical issues.", 142.0, 40 * 24 * 60)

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
            """)
            for cid, title, prev, proj, mib, mins, active, steps, parent, depth, aname in [
                ("ag-atlas", "Ship unified cross-AI TUI and handoff export",
                 "Build native ratatui session hub with live tabs and deep search",
                 atlas, 112.0, 0, 1, 42, "", 0, ""),
                ("ag-sub1", "Audit layout", "Check columns", atlas, 24.0, 2, 0, 8, "ag-atlas", 1, "LayoutAuditor"),
                ("ag-sub2", "Verify colors", "Check contrast", atlas, 18.0, 1, 0, 6, "ag-atlas", 1, "VisualQA"),
                ("ag-pulse", "Optimize audio waveform shader at 120fps",
                 "Move FFT smoothing into compute shader", pulse, 44.0, 180, 0, 26, "", 0, ""),
            ]:
                ts = (now - datetime.timedelta(minutes=mins)).isoformat()
                db.execute("INSERT INTO conversation_summaries VALUES (?,?,?,?,?,?,?,?,?,?)",
                           (cid, title, prev, ts, json.dumps([proj.as_uri()]), parent, depth, aname, active, steps))
                cdb = ag_dir / "conversations" / f"{cid}.db"
                with sqlite3.connect(cdb) as c:
                    c.execute("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_payload BLOB)")
                with cdb.open("r+b") as f:
                    f.truncate(max(cdb.stat().st_size, int(mib * 1024 * 1024)))
            tx = ag_dir / "brain/ag-atlas/.system_generated/logs/transcript.jsonl"
            tx.parent.mkdir(parents=True, exist_ok=True)
            tx.write_text("\n".join([
                json.dumps({"type": "USER_INPUT", "content": "<USER_REQUEST>\nCan we unify Antigravity, Codex, Claude, and OpenCode into one native TUI?\n</USER_REQUEST>"}),
                json.dumps({"type": "PLANNER_RESPONSE", "model": "gemini-3-pro", "content": "Built the native ratatui hub with provider tabs, semantic recency/storage heat, live badges, and inline modals."}),
                json.dumps({"type": "USER_INPUT", "content": "<USER_REQUEST>\nAdd deep transcript grep and Cross-AI Markdown handoff too.\n</USER_REQUEST>"}),
                json.dumps({"type": "PLANNER_RESPONSE", "model": "gemini-3-pro", "content": "Wired FTS5 + SQLite + JSONL grep under Ctrl-F and added Ctrl-X handoff export with clipboard copy."}),
            ]) + "\n")

        claude_dir = root / "claude/proj"
        claude_dir.mkdir(parents=True)
        ts_c = (now - datetime.timedelta(hours=5)).isoformat()
        (claude_dir / "cld-orbit.jsonl").write_text("\n".join([
            json.dumps({"sessionId": "cld-orbit", "cwd": str(orbit), "timestamp": ts_c, "type": "user",
                        "message": {"content": "Write release notes and upgrade checklist"}}),
            json.dumps({"sessionId": "cld-orbit", "cwd": str(orbit), "timestamp": ts_c, "type": "assistant",
                        "message": {"model": "claude-opus-4-6", "content": [{"type": "text", "text": "Drafted the release notes and tested every upgrade path."}]}}),
        ]) + "\n")

        oc_dir = root / "opencode"
        oc_dir.mkdir()
        with sqlite3.connect(oc_dir / "opencode.db") as odb:
            odb.executescript("""
                CREATE TABLE session_v2(id TEXT PRIMARY KEY, slug TEXT, directory TEXT, title TEXT,
                    time_created INTEGER, time_updated INTEGER, time_archived INTEGER, parent_id TEXT, workspace_id TEXT);
                CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, data TEXT);
                CREATE TABLE session_part(session_id TEXT, message_id TEXT, ordinal INTEGER, type TEXT, data TEXT);
            """)
            ms = int((now - datetime.timedelta(minutes=45)).timestamp() * 1000)
            odb.execute("INSERT INTO session_v2 VALUES (?,?,?,?,?,?,NULL,NULL,NULL)",
                        ("opc-atlas", "bench", str(atlas), "Benchmark local JSONL streaming search", ms - 60000, ms))
            odb.execute("INSERT INTO session_message VALUES ('m1','opc-atlas','user',1,?)",
                        (json.dumps({"text": "Benchmark JSONL grep throughput."}),))

        cfg = root / "config"
        cfg.mkdir()
        (cfg / "antigravity-index.json").write_text(json.dumps({
            "version": 2,
            "providers": {"antigravity": {"sessions": {"ag-atlas": {"alias": "", "pinned": True}}}}
        }))

        env = dict(
            os.environ,
            TERM="xterm-256color",
            COLORTERM="truecolor",
            AGENT_SESSION_HUB_NO_UPDATE_CHECK="1",
            CODEX_SESSION_HUB_SESSION_ROOT=str(codex_dir),
            CODEX_SESSION_HUB_ANTIGRAVITY_SESSION_ROOT=str(ag_dir),
            CODEX_SESSION_HUB_CLAUDE_SESSION_ROOT=str(root / "claude"),
            CODEX_SESSION_HUB_OPENCODE_SESSION_ROOT=str(oc_dir),
            CODEX_SESSION_HUB_CONFIG_ROOT=str(cfg),
            CODEX_SESSION_HUB_CACHE_ROOT=str(root / "cache"),
        )
        env.pop("AGENT_SESSION_HUB_UI", None)

        screen = pyte.Screen(160, 32)
        stream = pyte.Stream(screen)
        child = pexpect.spawn(str(BINARY), [], env=env, encoding="utf-8", codec_errors="replace", dimensions=(32, 160))
        try:
            collect(child, stream, 0.9)
            child.send("\x1b[B\x1b[B\x1b[C")
            collect(child, stream, 0.5)
            save_screen(screen, "sessionhub", "session-picker.png")
            child.send("\x18")
            collect(child, stream, 0.5)
            save_screen(screen, "sessionhub  (Ctrl-X Cross-AI Handoff)", "cross-ai-handoff.png")
            child.send("\x1b")
            collect(child, stream, 0.25)
            child.send("\x0b")
            collect(child, stream, 0.5)
            save_screen(screen, "sessionhub  (Ctrl-K Cleanup Dashboard)", "storage-cleanup.png")
            child.send("\x1b\x1b")
            collect(child, stream, 0.3)
        finally:
            child.close(force=True)


if __name__ == "__main__":
    main()
