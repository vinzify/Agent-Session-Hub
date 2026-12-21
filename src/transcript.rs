use crate::antigravity::strip_user_request_tags;
use crate::formatting::{compress_text, shorten_home_path};
use crate::paths::provider_session_root;
use crate::provider::ProviderKind;
use crate::session::SessionRecord;
use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const MAX_TAIL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_GREP_BYTES: u64 = 6 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TurnRole {
    User,
    Assistant,
}

#[derive(Clone, Debug)]
pub struct ChatTurn {
    pub role: TurnRole,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct RichTranscript {
    pub model: String,
    pub turn_count: usize,
    pub turns: Vec<ChatTurn>,
    pub last_assistant: String,
    pub last_user: String,
}

fn clean_turn_text(raw: &str, max_chars: usize) -> String {
    let trimmed = strip_user_request_tags(raw);
    let mut out_lines = Vec::new();
    for line in trimmed.lines() {
        let l = line.trim();
        if l.is_empty() {
            if !out_lines.is_empty()
                && out_lines
                    .last()
                    .is_some_and(|prev: &String| !prev.is_empty())
            {
                out_lines.push(String::new());
            }
            continue;
        }
        // Skip internal boilerplate wrappers.
        let lower = l.to_ascii_lowercase();
        if lower.starts_with("<environment_context>")
            || lower.starts_with("</environment_context>")
            || lower.starts_with("<system_message>")
            || lower.starts_with("<additional_metadata>")
            || lower.starts_with("# agents.md")
        {
            continue;
        }
        out_lines.push(l.to_string());
    }
    let joined = out_lines.join("\n").trim().to_string();
    if joined.chars().count() <= max_chars {
        joined
    } else {
        let prefix = joined
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect::<String>();
        format!("{prefix}…")
    }
}

fn push_turn(turns: &mut Vec<ChatTurn>, role: TurnRole, raw: &str) {
    let text = clean_turn_text(raw, 480);
    if text.len() < 2 {
        return;
    }
    if turns
        .last()
        .is_some_and(|prev| prev.role == role && prev.text == text)
    {
        return;
    }
    turns.push(ChatTurn { role, text });
}

fn read_tail_lines(path: &Path, max_bytes: u64) -> Vec<String> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let len = meta.len();
    let skip_first_partial = if len > max_bytes {
        let _ = file.seek(SeekFrom::Start(len - max_bytes));
        true
    } else {
        false
    };
    let mut reader = BufReader::new(file);
    let mut lines = Vec::new();
    if skip_first_partial {
        let mut discard = String::new();
        let _ = reader.read_line(&mut discard);
    }
    for line in reader.lines() {
        if let Ok(l) = line
            && !l.trim().is_empty()
        {
            lines.push(l);
        }
    }
    lines
}

fn extract_content_text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if let Some(arr) = content.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            let t = item.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(t, "text" | "input_text" | "output_text" | "")
                && let Some(text) = item.get("text").and_then(Value::as_str)
                && !text.trim().is_empty()
            {
                parts.push(text.trim());
            }
        }
        return parts.join("\n");
    }
    String::new()
}

fn load_codex_transcript(path: &Path, initial_model: &str) -> RichTranscript {
    let mut out = RichTranscript {
        model: initial_model.to_string(),
        ..RichTranscript::default()
    };
    let lines = read_tail_lines(path, MAX_TAIL_BYTES);
    let mut all_turns = Vec::new();
    for line in &lines {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = entry.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = entry.get("payload").unwrap_or(&Value::Null);
        match kind {
            "turn_context" | "token_usage_record" => {
                if let Some(m) = payload.get("model").and_then(Value::as_str)
                    && !m.trim().is_empty()
                {
                    out.model = m.trim().to_string();
                }
            }
            "event_msg" => {
                let sub = payload.get("type").and_then(Value::as_str).unwrap_or("");
                if sub == "user_message"
                    && let Some(msg) = payload.get("message").and_then(Value::as_str)
                {
                    push_turn(&mut all_turns, TurnRole::User, msg);
                } else if sub == "task_complete"
                    && let Some(msg) = payload.get("last_agent_message").and_then(Value::as_str)
                {
                    push_turn(&mut all_turns, TurnRole::Assistant, msg);
                }
            }
            "response_item" => {
                if payload.get("type").and_then(Value::as_str) == Some("message") {
                    let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
                    if let Some(content) = payload.get("content") {
                        let text = extract_content_text(content);
                        if !text.trim().is_empty() {
                            match role {
                                "user" => push_turn(&mut all_turns, TurnRole::User, &text),
                                "assistant" => {
                                    push_turn(&mut all_turns, TurnRole::Assistant, &text)
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    finalize_turns(out, all_turns)
}

fn load_claude_transcript(path: &Path, initial_model: &str, known_turns: usize) -> RichTranscript {
    let mut out = RichTranscript {
        model: initial_model.to_string(),
        turn_count: known_turns,
        ..RichTranscript::default()
    };
    let lines = read_tail_lines(path, MAX_TAIL_BYTES);
    let mut all_turns = Vec::new();
    for line in &lines {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = entry.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(message) = entry.get("message") else {
            continue;
        };
        if kind == "assistant"
            && let Some(m) = message.get("model").and_then(Value::as_str)
            && !m.trim().is_empty()
        {
            out.model = m.trim().to_string();
        }
        if matches!(kind, "user" | "assistant")
            && let Some(content) = message.get("content")
        {
            let text = extract_content_text(content);
            if !text.trim().is_empty() {
                let role = if kind == "user" {
                    TurnRole::User
                } else {
                    TurnRole::Assistant
                };
                push_turn(&mut all_turns, role, &text);
            }
        }
    }
    finalize_turns(out, all_turns)
}

fn load_opencode_transcript(session: &SessionRecord) -> RichTranscript {
    let mut out = RichTranscript {
        model: session.model.clone(),
        turn_count: session.turn_count,
        ..RichTranscript::default()
    };
    let Ok(conn) =
        Connection::open_with_flags(&session.file_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return out;
    };
    let _ = conn.busy_timeout(Duration::from_millis(150));
    let is_v2 = crate::antigravity::table_columns(&conn, "session_v2")
        .map(|cols| !cols.is_empty())
        .unwrap_or(false);
    let mut all_turns = Vec::new();
    if is_v2 {
        let has_parts = crate::antigravity::table_columns(&conn, "session_part")
            .map(|cols| !cols.is_empty())
            .unwrap_or(false);
        let mut part_texts: HashMap<String, String> = HashMap::new();
        if has_parts
            && let Ok(mut stmt) = conn.prepare(
                "SELECT message_id, data FROM session_part WHERE session_id = ?1 AND type = 'text' ORDER BY ordinal ASC",
            )
            && let Ok(rows) = stmt.query_map([&session.session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
        {
            for (msg_id, raw) in rows.flatten() {
                if let Ok(v) = serde_json::from_str::<Value>(&raw)
                    && let Some(t) = v.get("text").and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    part_texts
                        .entry(msg_id)
                        .and_modify(|existing| {
                            existing.push('\n');
                            existing.push_str(t.trim());
                        })
                        .or_insert_with(|| t.trim().to_string());
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, type, data FROM session_message WHERE session_id = ?1 AND type IN ('user','assistant') ORDER BY seq ASC",
        ) && let Ok(rows) = stmt.query_map([&session.session_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        }) {
            for (id, kind, raw) in rows.flatten() {
                let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if kind == "user" {
                    if let Some(t) = v.get("text").and_then(Value::as_str) {
                        push_turn(&mut all_turns, TurnRole::User, t);
                    }
                } else {
                    if let Some(m) = v.get("model") {
                        let name = m
                            .as_str()
                            .map(ToOwned::to_owned)
                            .or_else(|| {
                                m.get("modelID")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned)
                            })
                            .unwrap_or_default();
                        if !name.is_empty() {
                            out.model = name;
                        }
                    }
                    let text = part_texts
                        .get(&id)
                        .cloned()
                        .or_else(|| {
                            v.get("content")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .unwrap_or_default();
                    if !text.trim().is_empty() {
                        push_turn(&mut all_turns, TurnRole::Assistant, &text);
                    }
                }
            }
        }
    } else if let Ok(mut stmt) = conn.prepare(
        "SELECT m.data, p.data FROM message m JOIN part p ON p.message_id = m.id WHERE m.session_id = ?1 ORDER BY m.time_created ASC, p.time_created ASC",
    ) && let Ok(rows) = stmt.query_map([&session.session_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }) {
        for (m_raw, p_raw) in rows.flatten() {
            let Ok(m) = serde_json::from_str::<Value>(&m_raw) else {
                continue;
            };
            let Ok(p) = serde_json::from_str::<Value>(&p_raw) else {
                continue;
            };
            if p.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            let Some(text) = p.get("text").and_then(Value::as_str) else {
                continue;
            };
            match m.get("role").and_then(Value::as_str).unwrap_or("") {
                "user" => push_turn(&mut all_turns, TurnRole::User, text),
                "assistant" => push_turn(&mut all_turns, TurnRole::Assistant, text),
                _ => {}
            }
        }
    }
    finalize_turns(out, all_turns)
}

fn load_antigravity_transcript(session: &SessionRecord) -> RichTranscript {
    let mut out = RichTranscript {
        model: session.model.clone(),
        turn_count: session.turn_count,
        ..RichTranscript::default()
    };
    let root = provider_session_root(ProviderKind::Antigravity);
    let tx_path = root
        .join("brain")
        .join(&session.session_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    let mut all_turns = Vec::new();
    if tx_path.is_file() {
        let lines = read_tail_lines(&tx_path, MAX_TAIL_BYTES);
        for line in &lines {
            let Ok(entry) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let kind = entry.get("type").and_then(Value::as_str).unwrap_or("");
            match kind {
                "USER_INPUT" => {
                    if let Some(content) = entry.get("content").and_then(Value::as_str) {
                        push_turn(&mut all_turns, TurnRole::User, content);
                    }
                }
                "PLANNER_RESPONSE" => {
                    if let Some(m) = entry.get("model").and_then(Value::as_str)
                        && !m.trim().is_empty()
                    {
                        out.model = m.trim().to_string();
                    }
                    if let Some(content) = entry
                        .get("content")
                        .or_else(|| entry.get("response"))
                        .and_then(Value::as_str)
                    {
                        push_turn(&mut all_turns, TurnRole::Assistant, content);
                    }
                }
                _ => {}
            }
        }
    }
    // Also check FTS table for latest user/agent text if transcript log didn't yield assistant turns.
    if all_turns.is_empty() || !all_turns.iter().any(|t| t.role == TurnRole::Assistant) {
        let db = root.join("conversation_summaries.db");
        if let Ok(conn) = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY) {
            let _ = conn.busy_timeout(Duration::from_millis(120));
            if let Ok(cols) = crate::antigravity::table_columns(&conn, "conversations_fts")
                && cols.iter().any(|c| c == "user_body")
                && cols.iter().any(|c| c == "agent_body")
                && let Ok(mut stmt) = conn.prepare(
                    "SELECT user_body, agent_body FROM conversations_fts WHERE conversation_id = ?1 ORDER BY chunk_index DESC LIMIT 2",
                )
                && let Ok(rows) = stmt.query_map([&session.session_id], |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })
            {
                let mut chunks = rows.flatten().collect::<Vec<_>>();
                chunks.reverse();
                for (u, a) in chunks {
                    if all_turns.is_empty() && !u.trim().is_empty() {
                        push_turn(&mut all_turns, TurnRole::User, &u);
                    }
                    if !a.trim().is_empty() {
                        push_turn(&mut all_turns, TurnRole::Assistant, &a);
                    }
                }
            }
        }
    }
    if all_turns.is_empty() && !session.preview.trim().is_empty() {
        push_turn(&mut all_turns, TurnRole::User, &session.preview);
    }
    finalize_turns(out, all_turns)
}

fn finalize_turns(mut out: RichTranscript, all_turns: Vec<ChatTurn>) -> RichTranscript {
    if out.turn_count == 0 {
        out.turn_count = all_turns.len();
    }
    if let Some(last_a) = all_turns
        .iter()
        .rev()
        .find(|t| t.role == TurnRole::Assistant)
    {
        out.last_assistant = last_a.text.clone();
    }
    if let Some(last_u) = all_turns.iter().rev().find(|t| t.role == TurnRole::User) {
        out.last_user = last_u.text.clone();
    }
    let keep = 6usize;
    if all_turns.len() > keep {
        out.turns = all_turns[all_turns.len() - keep..].to_vec();
    } else {
        out.turns = all_turns;
    }
    out
}

pub fn load_rich_transcript(session: &SessionRecord) -> RichTranscript {
    match session.provider {
        ProviderKind::Codex => load_codex_transcript(&session.file_path, &session.model),
        ProviderKind::Claude => {
            load_claude_transcript(&session.file_path, &session.model, session.turn_count)
        }
        ProviderKind::Opencode => load_opencode_transcript(session),
        ProviderKind::Antigravity => load_antigravity_transcript(session),
    }
}

fn extract_snippet(haystack: &str, needle_lower: &str) -> Option<String> {
    let lower = haystack.to_ascii_lowercase();
    let idx = lower.find(needle_lower)?;
    // Walk back/forward by char boundaries safely.
    let char_start = haystack[..idx]
        .char_indices()
        .rev()
        .nth(48)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let char_end = haystack[idx..]
        .char_indices()
        .nth(140)
        .map(|(i, _)| idx + i)
        .unwrap_or(haystack.len());
    let snippet = compress_text(&haystack[char_start..char_end], 160);
    Some(snippet)
}

fn grep_jsonl_file(path: &Path, needle_lower: &str) -> Option<String> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file.take(MAX_GREP_BYTES));
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        if !line.to_ascii_lowercase().contains(needle_lower) {
            continue;
        }
        // Prefer matching inside parsed message text rather than raw JSON keys/paths.
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            let candidate = v
                .pointer("/payload/message")
                .or_else(|| v.pointer("/payload/last_agent_message"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| v.pointer("/payload/content").map(extract_content_text))
                .or_else(|| v.pointer("/message/content").map(extract_content_text))
                .unwrap_or_default();
            if let Some(snippet) = extract_snippet(&candidate, needle_lower) {
                return Some(snippet);
            }
        }
        if let Some(snippet) = extract_snippet(&line, needle_lower) {
            return Some(snippet);
        }
    }
    None
}

fn grep_opencode_db(db_path: &Path, needle: &str) -> HashMap<String, String> {
    let mut matches = HashMap::new();
    let Ok(conn) = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return matches;
    };
    let _ = conn.busy_timeout(Duration::from_millis(150));
    let pattern = format!("%{}%", needle.replace('%', "\\%").replace('_', "\\_"));
    let needle_lower = needle.to_ascii_lowercase();
    let is_v2 = crate::antigravity::table_columns(&conn, "session_v2")
        .map(|cols| !cols.is_empty())
        .unwrap_or(false);
    let queries: &[&str] = if is_v2 {
        &[
            "SELECT session_id, data FROM session_message WHERE lower(data) LIKE lower(?1) ESCAPE '\\' LIMIT 200",
            "SELECT session_id, data FROM session_part WHERE lower(data) LIKE lower(?1) ESCAPE '\\' LIMIT 200",
        ]
    } else {
        &[
            "SELECT m.session_id, p.data FROM part p JOIN message m ON m.id = p.message_id WHERE lower(p.data) LIKE lower(?1) ESCAPE '\\' LIMIT 200",
        ]
    };
    for sql in queries {
        if let Ok(mut stmt) = conn.prepare(sql)
            && let Ok(rows) = stmt.query_map([&pattern], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
        {
            for (sid, raw) in rows.flatten() {
                if matches.contains_key(&sid) {
                    continue;
                }
                let text = serde_json::from_str::<Value>(&raw)
                    .ok()
                    .and_then(|v| {
                        v.get("text")
                            .or_else(|| v.get("content"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .unwrap_or(raw);
                if let Some(snippet) = extract_snippet(&text, &needle_lower) {
                    matches.insert(sid, snippet);
                }
            }
        }
    }
    matches
}

pub fn deep_search_sessions(
    sessions: &[SessionRecord],
    needle: &str,
) -> HashMap<(ProviderKind, String), String> {
    let trimmed = needle.trim();
    if trimmed.len() < 2 {
        return HashMap::new();
    }
    let needle_lower = trimmed.to_ascii_lowercase();
    let mut results = HashMap::new();

    // First collect instant metadata hits.
    for s in sessions {
        if let Some(snip) = extract_snippet(&s.display_title, &needle_lower)
            .or_else(|| extract_snippet(&s.preview, &needle_lower))
        {
            results.insert((s.provider, s.session_id.clone()), snip);
        }
    }

    // Antigravity FTS5 search.
    if sessions
        .iter()
        .any(|s| s.provider == ProviderKind::Antigravity)
    {
        let root = provider_session_root(ProviderKind::Antigravity);
        for (id, body) in crate::antigravity::search_fts(&root, trimmed) {
            let snip =
                extract_snippet(&body, &needle_lower).unwrap_or_else(|| compress_text(&body, 140));
            results
                .entry((ProviderKind::Antigravity, id))
                .or_insert(snip);
        }
    }

    // OpenCode SQLite search.
    if let Some(op) = sessions
        .iter()
        .find(|s| s.provider == ProviderKind::Opencode)
    {
        for (id, snip) in grep_opencode_db(&op.file_path, trimmed) {
            results.entry((ProviderKind::Opencode, id)).or_insert(snip);
        }
    }

    // Codex & Claude streaming JSONL search (root sessions + agents not already matched).
    for s in sessions {
        if !matches!(s.provider, ProviderKind::Codex | ProviderKind::Claude) {
            continue;
        }
        let key = (s.provider, s.session_id.clone());
        if results.contains_key(&key) {
            continue;
        }
        if let Some(snip) = grep_jsonl_file(&s.file_path, &needle_lower) {
            results.insert(key, snip);
        }
    }

    results
}

pub fn build_handoff_markdown(session: &SessionRecord, transcript: &RichTranscript) -> String {
    let mut lines = vec![
        format!("# Session Handoff — {}", session.display_title),
        String::new(),
        format!(
            "- **Source AI:** {}{}",
            session.provider_label,
            if transcript.model.is_empty() {
                String::new()
            } else {
                format!(" (`{}`)", transcript.model)
            }
        ),
        format!(
            "- **Workspace:** `{}`{}",
            shorten_home_path(&session.project_path),
            if session.branch_display.is_empty() {
                String::new()
            } else {
                format!(" (branch `{}`)", session.branch_display)
            }
        ),
        format!(
            "- **Last Updated:** {} ({})",
            session.last_updated_text, session.last_updated_age
        ),
        format!("- **Session ID:** `{}`", session.session_id),
        String::new(),
    ];
    if !transcript.turns.is_empty() {
        lines.push("## Recent Conversation Turns".to_string());
        lines.push(String::new());
        for turn in &transcript.turns {
            let speaker = match turn.role {
                TurnRole::User => "### User",
                TurnRole::Assistant => "### Assistant",
            };
            lines.push(speaker.to_string());
            lines.push(turn.text.clone());
            lines.push(String::new());
        }
    } else if !session.preview.is_empty() {
        lines.push("## Initial Prompt".to_string());
        lines.push(String::new());
        lines.push(session.preview.clone());
        lines.push(String::new());
    }
    lines.push(
        "Continue from this state in the workspace above without re-doing completed work."
            .to_string(),
    );
    lines.join("\n")
}

pub fn save_handoff_file(session: &SessionRecord, content: &str) -> Result<PathBuf> {
    let safe_id: String = session
        .session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    let filename = format!(
        "ash-handoff-{}-{}.md",
        session.provider.name(),
        if safe_id.is_empty() {
            "session"
        } else {
            &safe_id
        }
    );
    let path = std::env::temp_dir().join(filename);
    fs::write(&path, content).with_context(|| format!("write handoff {}", path.display()))?;
    Ok(path)
}

pub fn resume_command_string(session: &SessionRecord) -> String {
    let cd_part = if session.project_path.is_empty() {
        String::new()
    } else {
        format!(
            "cd '{}' && ",
            crate::formatting::escape_sh_single_quotes(&session.project_path)
        )
    };
    match session.provider {
        ProviderKind::Codex => format!("{cd_part}codex resume {}", session.session_id),
        ProviderKind::Claude => format!("{cd_part}claude --resume {}", session.session_id),
        ProviderKind::Opencode => format!("{cd_part}opencode --session {}", session.session_id),
        ProviderKind::Antigravity => {
            format!("{cd_part}agy --conversation {}", session.session_id)
        }
    }
}

pub fn copy_to_clipboard(text: &str) -> Result<&'static str> {
    fn try_pipe(program: &str, args: &[&str], text: &str) -> bool {
        let Ok(binary) = which::which(program) else {
            return false;
        };
        let Ok(mut child) = Command::new(binary)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        child.wait().is_ok_and(|s| s.success())
    }

    #[cfg(target_os = "macos")]
    if try_pipe("pbcopy", &[], text) {
        return Ok("pbcopy");
    }
    #[cfg(target_os = "windows")]
    if try_pipe("clip", &[], text) {
        return Ok("clip");
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() && try_pipe("wl-copy", &[], text) {
            return Ok("wl-copy");
        }
        if try_pipe("xclip", &["-selection", "clipboard"], text) {
            return Ok("xclip");
        }
        if try_pipe("xsel", &["--clipboard", "--input"], text) {
            return Ok("xsel");
        }
        if try_pipe("wl-copy", &[], text) {
            return Ok("wl-copy");
        }
    }

    // Fallback: OSC 52 terminal clipboard escape sequence (works over SSH/Konsole/Kitty/WezTerm).
    if text.len() <= 64 * 1024 {
        let b64 = base64_encode(text.as_bytes());
        let mut stderr = std::io::stderr();
        if write!(stderr, "\x1b]52;c;{b64}\x07").is_ok() && stderr.flush().is_ok() {
            return Ok("terminal OSC 52");
        }
    }
    Err(anyhow!(
        "no clipboard tool found (install wl-copy, xclip, or pbcopy)"
    ))
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encodes_ascii_for_osc52() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"ag-123"), "YWctMTIz");
    }

    #[test]
    fn codex_transcript_extracts_model_and_recent_turns() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("chat.jsonl");
        let lines = [
            serde_json::json!({"type":"turn_context","payload":{"model":"gpt-6.3-astra"}}),
            serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"Fix the login validation bug"}}),
            serde_json::json!({"type":"event_msg","payload":{"type":"task_complete","last_agent_message":"Updated the login validator and added unit tests."}}),
        ];
        fs::write(
            &file,
            lines
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let tx = load_codex_transcript(&file, "");
        assert_eq!(tx.model, "gpt-6.3-astra");
        assert_eq!(tx.turns.len(), 2);
        assert_eq!(tx.turns[0].role, TurnRole::User);
        assert_eq!(tx.turns[1].role, TurnRole::Assistant);
        assert!(tx.last_assistant.contains("Updated the login validator"));
    }
}
