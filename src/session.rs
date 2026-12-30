use crate::cache::SessionCache;
use crate::config::AliasIndex;
use crate::formatting::{compress_text, format_relative_age, format_timestamp, project_name};
use crate::git::{GitContext, apply_recorded_branch, get_git_context, workspace_label};
use crate::paths::provider_session_root;
use crate::provider::ProviderKind;
use anyhow::{Context, Result};
use chrono::{DateTime, Local, TimeZone, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct SessionRecord {
    pub provider: ProviderKind,
    pub provider_label: String,
    pub supports_delete: bool,
    pub session_id: String,
    pub timestamp: DateTime<Local>,
    pub timestamp_text: String,
    pub last_updated: DateTime<Local>,
    pub last_updated_text: String,
    pub last_updated_age: String,
    pub project_path: String,
    pub project_key: String,
    pub project_name: String,
    pub repo_root: String,
    pub git_checkout: Option<crate::git::Checkout>,
    pub checkout_change: Option<crate::git::CheckoutChange>,
    pub repo_name: String,
    pub branch_name: String,
    pub branch_display: String,
    pub is_detached_head: bool,
    pub workspace_key: String,
    pub workspace_label: String,
    pub file_path: PathBuf,
    pub file_modified: Option<std::time::SystemTime>,
    pub project_exists: bool,
    pub alias: String,
    pub preview: String,
    pub display_title: String,
    pub slug: String,
    pub storage_bytes: u64,
    pub storage_size_is_estimate: bool,
    pub is_agent: bool,
    pub root_session_id: String,
    pub parent_session_id: String,
    pub agent_depth: usize,
    pub agent_path: String,
    pub agent_nickname: String,
    pub pinned: bool,
    pub is_active: bool,
    pub model: String,
    pub turn_count: usize,
}

impl SessionRecord {
    // Recheck only the selected workspace, never on every redraw.
    pub fn checkout_changed_since_preview(&self) -> bool {
        if !self.project_exists {
            return Path::new(&self.project_path).is_dir();
        }
        crate::git::Checkout::at(&self.project_path) != self.git_checkout
    }
}

#[derive(Clone, Debug)]
pub struct DisplaySession {
    pub session: SessionRecord,
    pub display_number: usize,
    pub group_key: String,
}

impl DisplaySession {
    pub fn connected_root<'a>(
        &self,
        mut candidates: impl Iterator<Item = &'a Self>,
    ) -> Option<&'a Self> {
        if !self.session.is_agent {
            return None;
        }
        candidates.find(|entry| {
            entry.session.provider == self.session.provider
                && !entry.session.is_agent
                && entry.session.session_id == self.session.root_session_id
        })
    }
}

// Only parser results are cached. Aliases, ages, project existence and Git state
// are rebuilt on every load so the cache cannot freeze those live values.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SessionMetadata {
    session_id: String,
    timestamp: DateTime<Local>,
    last_updated: DateTime<Local>,
    project_path: String,
    preview: String,
    recorded_branch_name: String,
    recorded_detached_head: bool,
    slug: String,
    codex_lineage: Option<Value>,
    #[serde(default)]
    claude_lineage: Option<Value>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    turn_count: usize,
}

impl SessionMetadata {
    fn into_record(
        self,
        provider: ProviderKind,
        file_path: &Path,
        index: &AliasIndex,
        git_cache: &mut HashMap<String, GitContext>,
    ) -> SessionRecord {
        let alias = index.get_alias(provider, &self.session_id);
        let pinned = index.is_pinned(provider, &self.session_id);
        let mut session = new_session_record(
            provider,
            self.session_id,
            self.timestamp,
            self.last_updated,
            self.project_path,
            self.preview,
            alias,
            file_path.to_path_buf(),
            self.recorded_branch_name,
            self.recorded_detached_head,
            String::new(),
            self.slug,
            git_cache,
        );
        session.pinned = pinned;
        session.model = self.model;
        session.turn_count = self.turn_count;
        if let Some(lineage) = self.codex_lineage {
            apply_codex_lineage(&mut session, &lineage);
        }
        if let Some(lineage) = self.claude_lineage {
            session.is_agent = true;
            session.root_session_id = strv(&lineage, "root");
            let parent = strv(&lineage, "parent_agent");
            session.parent_session_id = if parent.is_empty() {
                session.root_session_id.clone()
            } else {
                format!("@agent:{parent}")
            };
            session.agent_depth = 1;
            session.agent_path = strv(&lineage, "path");
            session.agent_nickname = strv(&lineage, "name");
            session.slug = strv(&lineage, "agent_id");
        }
        session
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecurityScanIdentity {
    pub key: String,
    pub label: String,
    pub root_path: String,
}

pub fn security_scan_identity(project_path: &str) -> Option<SecurityScanIdentity> {
    let normalized = project_path.replace('\\', "/");
    let components = normalized
        .split('/')
        .filter(|component| !component.is_empty())
        .collect::<Vec<_>>();
    let scan_index = components.iter().position(|component| {
        component
            .to_ascii_lowercase()
            .starts_with("codex-security-scans-")
    })?;
    let repository = *components.get(scan_index + 1)?;
    let run = *components.get(scan_index + 2)?;
    let prefix = if normalized.starts_with('/') { "/" } else { "" };
    let root_path = format!("{prefix}{}", components[..=scan_index + 2].join("/"));
    Some(SecurityScanIdentity {
        key: if cfg!(windows) {
            root_path.to_ascii_lowercase()
        } else {
            root_path.clone()
        },
        label: format!("{repository} · {run}"),
        root_path,
    })
}

fn session_group_key(session: &SessionRecord) -> String {
    if session.provider == ProviderKind::Codex
        && let Some(scan) = security_scan_identity(&session.project_path)
    {
        return format!("security-scan:{}", scan.key);
    }
    if session.workspace_key.trim().is_empty() {
        session.project_key.clone()
    } else {
        session.workspace_key.clone()
    }
}

fn meaningful_user_text(text: &str) -> bool {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.len() < 12 {
        return false;
    }
    let lower = clean.to_ascii_lowercase();
    if lower.starts_with("<environment_context>")
        || lower.starts_with("# agents.md")
        || lower.starts_with("agents.md")
    {
        return false;
    }
    !clean.trim_start().starts_with('<')
}

fn obj<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object()?.get(key)
}

fn strv(value: &Value, key: &str) -> String {
    obj(value, key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn codex_preview_candidate(entry: &Value) -> String {
    let entry_type = strv(entry, "type");
    let payload = obj(entry, "payload").unwrap_or(&Value::Null);

    if entry_type == "event_msg" && strv(payload, "type") == "user_message" {
        return strv(payload, "message");
    }

    if entry_type == "response_item"
        && strv(payload, "type") == "message"
        && strv(payload, "role") == "user"
    {
        if let Some(content) = obj(payload, "content").and_then(Value::as_array) {
            for item in content {
                if strv(item, "type") == "input_text" {
                    let text = strv(item, "text");
                    if !text.is_empty() {
                        return text;
                    }
                }
            }
        }
    }

    String::new()
}

fn claude_message_content(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    if let Some(items) = content.as_array() {
        for item in items {
            let item_type = strv(item, "type");
            if item_type == "text" || item_type == "input_text" {
                let text = strv(item, "text");
                if !text.is_empty() {
                    return text;
                }
            }
        }
    }
    String::new()
}

fn claude_preview_candidate(entry: &Value) -> String {
    if strv(entry, "type") == "user" {
        if let Some(message) = obj(entry, "message") {
            if let Some(content) = obj(message, "content") {
                return claude_message_content(content);
            }
        }
    }
    String::new()
}

fn parse_rfc3339_local(value: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|timestamp| timestamp.with_timezone(&Local))
}

fn local_from_system_time(metadata: &fs::Metadata) -> DateTime<Local> {
    metadata
        .modified()
        .ok()
        .map(DateTime::<Local>::from)
        .unwrap_or_else(Local::now)
}

fn local_from_millis(millis: i64) -> Option<DateTime<Local>> {
    Utc.timestamp_millis_opt(millis)
        .single()
        .map(|timestamp| timestamp.with_timezone(&Local))
}

fn new_session_record(
    provider: ProviderKind,
    session_id: String,
    timestamp: DateTime<Local>,
    last_updated: DateTime<Local>,
    project_path: String,
    preview: String,
    alias: String,
    file_path: PathBuf,
    recorded_branch_name: String,
    recorded_detached_head: bool,
    title_hint: String,
    slug: String,
    git_context_cache: &mut HashMap<String, GitContext>,
) -> SessionRecord {
    let normalized_project_path = crate::paths::normalize_path(&project_path);
    let project_name_value = project_name(&normalized_project_path);
    let detected_git = get_git_context(&normalized_project_path, git_context_cache);
    let git_context = apply_recorded_branch(
        &detected_git,
        &normalized_project_path,
        &recorded_branch_name,
        recorded_detached_head,
    );
    let preview_text = compress_text(&preview, 160);
    let display_title = if !alias.trim().is_empty() {
        alias.clone()
    } else if !title_hint.trim().is_empty() {
        title_hint.clone()
    } else if !preview_text.is_empty() {
        preview_text.clone()
    } else if !slug.trim().is_empty() {
        slug.clone()
    } else {
        format!("{} session {}", provider.display_name(), session_id)
    };
    let file_metadata = (provider != ProviderKind::Opencode)
        .then(|| fs::metadata(&file_path).ok())
        .flatten();
    let storage_bytes = file_metadata.as_ref().map_or(0, |m| m.len());

    let root_session_id = session_id.clone();
    SessionRecord {
        provider,
        provider_label: provider.display_name().to_string(),
        supports_delete: provider.supports_delete(),
        session_id,
        timestamp,
        timestamp_text: format_timestamp(timestamp),
        last_updated,
        last_updated_text: format_timestamp(last_updated),
        last_updated_age: format_relative_age(last_updated),
        project_path: normalized_project_path.clone(),
        project_key: normalized_project_path.to_ascii_lowercase(),
        project_name: project_name_value.clone(),
        repo_root: git_context.repo_root.clone(),
        git_checkout: git_context.checkout,
        checkout_change: None,
        repo_name: git_context.repo_name.clone(),
        branch_name: git_context.branch_name.clone(),
        branch_display: git_context.branch_display.clone(),
        is_detached_head: git_context.is_detached_head,
        workspace_key: git_context.workspace_key.clone(),
        workspace_label: workspace_label(
            &git_context.repo_name,
            &git_context.branch_display,
            &project_name_value,
            &normalized_project_path,
            &git_context.repo_root,
        ),
        file_modified: file_metadata.and_then(|m| m.modified().ok()),
        file_path,
        project_exists: !normalized_project_path.is_empty()
            && Path::new(&normalized_project_path).exists(),
        alias,
        preview: preview_text,
        display_title,
        slug,
        storage_bytes,
        storage_size_is_estimate: provider == ProviderKind::Opencode,
        is_agent: false,
        root_session_id,
        parent_session_id: String::new(),
        agent_depth: 0,
        agent_path: String::new(),
        agent_nickname: String::new(),
        pinned: false,
        is_active: false,
        model: String::new(),
        turn_count: 0,
    }
}

fn apply_codex_lineage(session: &mut SessionRecord, meta: &Value) {
    let spawn = obj(meta, "source")
        .and_then(|source| obj(source, "subagent"))
        .and_then(|subagent| obj(subagent, "thread_spawn"));
    let Some(spawn) = spawn else {
        return;
    };

    session.is_agent = true;
    session.root_session_id = strv(meta, "session_id");
    if session.root_session_id.is_empty() {
        session.root_session_id = session.session_id.clone();
    }
    session.parent_session_id = strv(spawn, "parent_thread_id");
    session.agent_depth = obj(spawn, "depth")
        .and_then(Value::as_u64)
        .and_then(|depth| usize::try_from(depth).ok())
        .unwrap_or(1);
    session.agent_path = strv(spawn, "agent_path");
    session.agent_nickname = strv(spawn, "agent_nickname");
}

fn read_codex_session_file(file_path: &Path) -> Result<Option<SessionMetadata>> {
    let metadata =
        fs::metadata(file_path).with_context(|| format!("read {}", file_path.display()))?;
    let file = File::open(file_path).with_context(|| format!("open {}", file_path.display()))?;
    let reader = BufReader::new(file);

    let mut meta: Option<Value> = None;
    let mut preview = String::new();
    let mut fallback_preview = String::new();
    let mut model = String::new();
    let mut scanned_lines = 0usize;

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        scanned_lines += 1;
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let entry_type = strv(&entry, "type");
        if meta.is_none() && entry_type == "session_meta" {
            meta = obj(&entry, "payload").cloned();
        }
        if model.is_empty()
            && matches!(entry_type.as_str(), "turn_context" | "token_usage_record")
            && let Some(payload) = obj(&entry, "payload")
        {
            let candidate_model = strv(payload, "model");
            if !candidate_model.is_empty() {
                model = candidate_model;
            }
        }

        let candidate = codex_preview_candidate(&entry);
        if !candidate.trim().is_empty() {
            if fallback_preview.is_empty() {
                fallback_preview = candidate.clone();
            }
            if preview.is_empty() && meaningful_user_text(&candidate) {
                preview = candidate;
            }
        }
        if meta.is_some() && !preview.is_empty() && (!model.is_empty() || scanned_lines >= 48) {
            break;
        }
    }

    let Some(meta) = meta else {
        return Ok(None);
    };
    let session_id = strv(&meta, "id");
    if session_id.trim().is_empty() {
        return Ok(None);
    }

    let timestamp = parse_rfc3339_local(&strv(&meta, "timestamp"))
        .unwrap_or_else(|| local_from_system_time(&metadata));
    let last_updated = local_from_system_time(&metadata);
    if preview.is_empty() {
        preview = fallback_preview;
    }

    let git = obj(&meta, "git").unwrap_or(&Value::Null);
    let recorded_branch_name = strv(git, "branch");
    let lineage = obj(&meta, "source")
        .and_then(|source| obj(source, "subagent"))
        .and_then(|subagent| obj(subagent, "thread_spawn"))
        .map(|spawn| {
            serde_json::json!({
                "session_id": strv(&meta, "session_id"),
                "source": { "subagent": { "thread_spawn": spawn } }
            })
        });
    Ok(Some(SessionMetadata {
        session_id,
        timestamp,
        last_updated,
        project_path: strv(&meta, "cwd"),
        preview: compress_text(&preview, 160),
        recorded_detached_head: recorded_branch_name == "HEAD",
        recorded_branch_name,
        slug: String::new(),
        codex_lineage: lineage,
        claude_lineage: None,
        model,
        turn_count: 0,
    }))
}

fn claude_history_path() -> PathBuf {
    provider_session_root(ProviderKind::Claude)
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("history.jsonl")
}

fn claude_history_index() -> Result<HashMap<String, Value>> {
    let history_path = claude_history_path();
    if !history_path.exists() {
        return Ok(HashMap::new());
    }
    let file =
        File::open(&history_path).with_context(|| format!("open {}", history_path.display()))?;
    let reader = BufReader::new(file);
    let mut index = HashMap::new();
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let session_id = strv(&entry, "sessionId");
        if !session_id.is_empty() {
            index.insert(session_id, entry);
        }
    }
    Ok(index)
}

fn read_claude_session_file(
    file_path: &Path,
    history_index: &HashMap<String, Value>,
) -> Result<Option<SessionMetadata>> {
    let metadata =
        fs::metadata(file_path).with_context(|| format!("read {}", file_path.display()))?;
    let last_modified = local_from_system_time(&metadata);
    let file = File::open(file_path).with_context(|| format!("open {}", file_path.display()))?;
    let reader = BufReader::new(file);

    let mut session_id = String::new();
    let mut project_path = String::new();
    let mut preview = String::new();
    let mut fallback_preview = String::new();
    let mut timestamp: Option<DateTime<Local>> = None;
    let mut last_updated: Option<DateTime<Local>> = None;
    let mut recorded_branch_name = String::new();
    let mut recorded_detached_head = false;
    let mut slug = String::new();
    let mut model = String::new();
    let mut turn_count = 0usize;

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };

        let entry_type = strv(&entry, "type");
        if matches!(entry_type.as_str(), "user" | "assistant") {
            turn_count += 1;
        }
        if entry_type == "assistant"
            && let Some(message) = obj(&entry, "message")
        {
            let candidate_model = strv(message, "model");
            if !candidate_model.is_empty() {
                model = candidate_model;
            }
        }

        if session_id.is_empty() {
            session_id = strv(&entry, "sessionId");
        }
        if project_path.is_empty() {
            project_path = strv(&entry, "cwd");
        }
        if slug.is_empty() {
            slug = strv(&entry, "slug");
        }

        let git_branch = strv(&entry, "gitBranch");
        if !git_branch.is_empty() {
            if git_branch == "HEAD" {
                recorded_detached_head = true;
                recorded_branch_name.clear();
            } else {
                recorded_detached_head = false;
                recorded_branch_name = git_branch;
            }
        }

        let entry_timestamp = strv(&entry, "timestamp");
        if let Some(parsed) = parse_rfc3339_local(&entry_timestamp) {
            timestamp = match timestamp {
                Some(current) if current <= parsed => Some(current),
                _ => Some(parsed),
            };
            last_updated = match last_updated {
                Some(current) if current >= parsed => Some(current),
                _ => Some(parsed),
            };
        }

        let candidate = claude_preview_candidate(&entry);
        if !candidate.trim().is_empty() {
            if fallback_preview.is_empty() {
                fallback_preview = candidate.clone();
            }
            if preview.is_empty() && meaningful_user_text(&candidate) {
                preview = candidate;
            }
        }
    }

    if session_id.is_empty() {
        session_id = file_path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string();
    }

    let history_entry = history_index.get(&session_id);
    if preview.is_empty() {
        if let Some(display) = history_entry.map(|entry| strv(entry, "display")) {
            if meaningful_user_text(&display) {
                preview = display;
            }
        }
    }
    if preview.is_empty() {
        preview = fallback_preview;
    }

    if project_path.is_empty() {
        if let Some(entry) = history_entry {
            project_path = strv(entry, "project");
        }
    }

    if timestamp.is_none() {
        if let Some(entry) = history_entry {
            if let Some(millis) = obj(entry, "timestamp").and_then(Value::as_i64) {
                if let Some(dt_utc) = Utc.timestamp_millis_opt(millis).single() {
                    timestamp = Some(dt_utc.with_timezone(&Local));
                }
            }
        }
    }

    let timestamp = timestamp.unwrap_or(last_modified);
    let last_updated = last_updated.unwrap_or(last_modified);

    let mut claude_lineage = None;
    if let Some(agent) = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("agent-"))
        && crate::local_store::valid_component(agent)
        && let Some(base) = file_path
            .ancestors()
            .find(|p| p.file_name().is_some_and(|n| n == "subagents"))
        && let Some(root) = base
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
        && crate::local_store::valid_component(root)
    {
        let relative = file_path
            .strip_prefix(base)?
            .to_string_lossy()
            .replace('\\', "/");
        let sidecar = file_path.with_extension("meta.json");
        let meta = fs::symlink_metadata(&sidecar)
            .ok()
            .filter(|m| m.is_file())
            .and_then(|_| fs::read(sidecar).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .unwrap_or(Value::Null);
        claude_lineage = Some(
            serde_json::json!({"root":root,"parent_agent":strv(&meta,"parentAgentId"),"path":relative,"name":agent,"agent_id":agent}),
        );
        session_id = format!("{root}:agent:{relative}");
    }
    Ok(Some(SessionMetadata {
        session_id,
        timestamp,
        last_updated,
        project_path,
        preview: compress_text(&preview, 160),
        recorded_branch_name,
        recorded_detached_head,
        slug,
        codex_lineage: None,
        claude_lineage,
        model,
        turn_count,
    }))
}

#[derive(Clone, Copy)]
enum OpenCodeLayout {
    Legacy,
    V2,
}

impl OpenCodeLayout {
    fn session_table(self) -> &'static str {
        match self {
            Self::Legacy => "session",
            Self::V2 => "session_v2",
        }
    }
}

fn require_opencode_columns(
    conn: &Connection,
    table: &str,
    required: &[&str],
) -> Result<Vec<String>> {
    let columns = crate::antigravity::table_columns(conn, table)?;
    anyhow::ensure!(
        required
            .iter()
            .all(|name| columns.iter().any(|column| column == name)),
        "unsupported OpenCode {table} schema; required columns: {} (history left unchanged)",
        required.join(", ")
    );
    Ok(columns)
}

fn opencode_preview_index(
    conn: &Connection,
    layout: OpenCodeLayout,
) -> Result<HashMap<String, String>> {
    let query = match layout {
        OpenCodeLayout::Legacy => {
            require_opencode_columns(
                conn,
                "message",
                &["id", "session_id", "time_created", "data"],
            )?;
            require_opencode_columns(conn, "part", &["message_id", "time_created", "data"])?;
            "select m.session_id, m.data, p.data from message m join part p on p.message_id = m.id order by m.time_created asc, p.time_created asc"
        }
        OpenCodeLayout::V2 => {
            require_opencode_columns(
                conn,
                "session_message",
                &["id", "session_id", "type", "seq", "data"],
            )?;
            // v2 user text lives on the typed message, not in assistant parts.
            "select session_id, data, NULL from session_message where type='user' order by session_id, seq, id"
        }
    };
    let mut statement = conn.prepare(query)?;
    let mut rows = statement.query([])?;
    let mut previews = HashMap::new();
    let mut fallbacks = HashMap::new();

    while let Some(row) = rows.next()? {
        let session_id: String = row.get(0)?;
        let message_data: String = row.get(1)?;
        let part_data: Option<String> = row.get(2)?;

        let Ok(message) = serde_json::from_str::<Value>(&message_data) else {
            continue;
        };
        let candidate = match layout {
            OpenCodeLayout::Legacy => {
                if strv(&message, "role") != "user" {
                    continue;
                }
                let Some(part_data) = part_data else {
                    continue;
                };
                let Ok(part) = serde_json::from_str::<Value>(&part_data) else {
                    continue;
                };
                if strv(&part, "type") != "text" {
                    continue;
                }
                strv(&part, "text")
            }
            OpenCodeLayout::V2 => strv(&message, "text"),
        };
        if candidate.trim().is_empty() {
            continue;
        }

        fallbacks
            .entry(session_id.clone())
            .or_insert_with(|| candidate.clone());
        if meaningful_user_text(&candidate) {
            previews.entry(session_id).or_insert(candidate);
        }
    }

    for (session_id, candidate) in fallbacks {
        previews.entry(session_id).or_insert(candidate);
    }

    Ok(previews)
}

fn add_opencode_storage_sizes(
    conn: &Connection,
    query: &str,
    sizes: &mut HashMap<String, u64>,
) -> Result<()> {
    let mut statement = conn.prepare(query)?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (session_id, bytes) = row?;
        *sizes.entry(session_id).or_default() += u64::try_from(bytes).unwrap_or(0);
    }
    Ok(())
}

fn opencode_storage_sizes(
    conn: &Connection,
    layout: OpenCodeLayout,
) -> Result<HashMap<String, u64>> {
    let mut sizes = HashMap::new();
    match layout {
        OpenCodeLayout::Legacy => {
            add_opencode_storage_sizes(
                conn,
                "select session_id, coalesce(sum(length(cast(data as blob))), 0) from message group by session_id",
                &mut sizes,
            )?;
            add_opencode_storage_sizes(
                conn,
                "select m.session_id, coalesce(sum(length(cast(p.data as blob))), 0) from part p join message m on m.id = p.message_id group by m.session_id",
                &mut sizes,
            )?;
        }
        OpenCodeLayout::V2 => {
            add_opencode_storage_sizes(
                conn,
                "select session_id, coalesce(sum(length(cast(data as blob))), 0) from session_message group by session_id",
                &mut sizes,
            )?;
            // Older v2 databases stored assistant content inside message JSON.
            // Newer versions also have a separate session_part table.
            if !crate::antigravity::table_columns(conn, "session_part")?.is_empty() {
                require_opencode_columns(conn, "session_part", &["session_id", "data"])?;
                add_opencode_storage_sizes(
                    conn,
                    "select session_id, coalesce(sum(length(cast(data as blob))), 0) from session_part group by session_id",
                    &mut sizes,
                )?;
            }
        }
    }
    Ok(sizes)
}

fn opencode_session_stats(
    conn: &Connection,
    layout: OpenCodeLayout,
) -> (HashMap<String, String>, HashMap<String, usize>) {
    let mut models = HashMap::new();
    let mut counts = HashMap::new();
    let query = match layout {
        OpenCodeLayout::Legacy => "select session_id, data from message order by time_created asc",
        OpenCodeLayout::V2 => {
            "select session_id, type, data from session_message where type in ('user','assistant') order by seq asc"
        }
    };
    let Ok(mut stmt) = conn.prepare(query) else {
        return (models, counts);
    };
    match layout {
        OpenCodeLayout::Legacy => {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                for (session_id, data) in rows.flatten() {
                    if let Ok(v) = serde_json::from_str::<Value>(&data) {
                        let role = strv(&v, "role");
                        if matches!(role.as_str(), "user" | "assistant") {
                            *counts.entry(session_id.clone()).or_insert(0) += 1;
                        }
                        let m = strv(&v, "modelID");
                        let m = if m.is_empty() { strv(&v, "model") } else { m };
                        if !m.is_empty() {
                            models.insert(session_id, m);
                        }
                    }
                }
            }
        }
        OpenCodeLayout::V2 => {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            }) {
                for (session_id, msg_type, data) in rows.flatten() {
                    *counts.entry(session_id.clone()).or_insert(0) += 1;
                    if msg_type == "assistant"
                        && let Ok(v) = serde_json::from_str::<Value>(&data)
                    {
                        let m = obj(&v, "model")
                            .and_then(|mv| {
                                mv.as_str().map(ToOwned::to_owned).or_else(|| {
                                    let id = strv(mv, "modelID");
                                    if !id.is_empty() {
                                        Some(id)
                                    } else {
                                        let name = strv(mv, "id");
                                        (!name.is_empty()).then_some(name)
                                    }
                                })
                            })
                            .unwrap_or_default();
                        if !m.is_empty() {
                            models.insert(session_id, m);
                        }
                    }
                }
            }
        }
    }
    (models, counts)
}

fn load_opencode_sessions_from_db(
    db_path: &Path,
    index: &AliasIndex,
) -> Result<Vec<SessionRecord>> {
    let mut connection =
        Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("open {}", db_path.display()))?;
    connection.busy_timeout(std::time::Duration::from_millis(250))?;
    // Keep schema, previews, rows, and archive/cascade checks on one read-only
    // snapshot even while the native CLI writes or migrates its database.
    let snapshot = connection.transaction()?;
    let conn: &Connection = &snapshot;
    // Match the native v2 session store. Never merge its legacy leftovers back
    // into the picker (which could resurrect deleted/archived migrated chats).
    let layout = if crate::antigravity::table_columns(conn, "session_v2")?.is_empty() {
        OpenCodeLayout::Legacy
    } else {
        OpenCodeLayout::V2
    };
    let table = layout.session_table();
    let columns = require_opencode_columns(
        conn,
        table,
        &[
            "id",
            "slug",
            "directory",
            "title",
            "time_created",
            "time_updated",
            "time_archived",
        ],
    )?;
    let previews = opencode_preview_index(conn, layout)?;
    let storage_sizes = opencode_storage_sizes(conn, layout)?;
    let (session_models, session_counts) = opencode_session_stats(conn, layout);
    let has_parent = columns.iter().any(|c| c == "parent_id");
    let parent = if has_parent {
        "coalesce(s.parent_id,'')"
    } else {
        "''"
    };
    let workspace_columns = crate::antigravity::table_columns(conn, "workspace")?;
    let has_branch = columns.iter().any(|c| c == "workspace_id")
        && ["id", "branch"]
            .iter()
            .all(|name| workspace_columns.iter().any(|c| c == name));
    let (branch, join) = if has_branch {
        ("w.branch", "left join workspace w on w.id=s.workspace_id")
    } else {
        ("NULL", "")
    };
    let mut statement = conn.prepare(&format!(
        "select s.id, s.slug, s.directory, coalesce(s.title,''), s.time_created, s.time_updated, {branch}, {parent} from {table} s {join} where s.time_archived is null order by s.time_updated desc",
    ))?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, String>(7)?,
        ))
    })?;

    let mut git_cache = HashMap::new();
    let mut sessions = Vec::new();
    for row in rows {
        let (session_id, slug, directory, title, created_at, updated_at, branch, parent) = row?;
        let recorded_detached_head = branch.as_deref() == Some("HEAD");
        let recorded_branch_name = if recorded_detached_head {
            String::new()
        } else {
            branch.unwrap_or_default()
        };
        let timestamp = local_from_millis(created_at).unwrap_or_else(Local::now);
        let last_updated = local_from_millis(updated_at).unwrap_or(timestamp);
        let preview = previews
            .get(&session_id)
            .cloned()
            .unwrap_or_else(|| title.clone());

        let mut session = new_session_record(
            ProviderKind::Opencode,
            session_id.clone(),
            timestamp,
            last_updated,
            directory,
            preview,
            index.get_alias(ProviderKind::Opencode, &session_id),
            db_path.to_path_buf(),
            recorded_branch_name,
            recorded_detached_head,
            title.clone(),
            slug,
            &mut git_cache,
        );
        session.storage_bytes = storage_sizes.get(&session_id).copied().unwrap_or(0)
            + session_id.len() as u64
            + session.slug.len() as u64
            + session.project_path.len() as u64
            + session.display_title.len() as u64
            + session.branch_display.len() as u64;
        session.pinned = index.is_pinned(ProviderKind::Opencode, &session_id);
        session.model = session_models.get(&session_id).cloned().unwrap_or_default();
        session.turn_count = session_counts.get(&session_id).copied().unwrap_or(0);
        if !parent.is_empty() && parent != session.session_id {
            session.is_agent = true;
            session.parent_session_id = parent;
            session.agent_nickname = title;
        }
        sessions.push(session);
    }

    if has_parent {
        // Archived rows are intentionally absent from the picker. Do not let a
        // native cascading delete silently remove hidden descendants as well.
        let mut statement = conn.prepare(&format!(
            "SELECT id,coalesce(parent_id,''),time_archived FROM {table}"
        ))?;
        let all = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let parents = all
            .iter()
            .map(|(id, parent, _)| (id.as_str(), parent.as_str()))
            .collect::<HashMap<_, _>>();
        let mut protected = HashSet::new();
        for (_, parent, archived) in &all {
            if archived.is_none() {
                continue;
            }
            let mut parent = parent.as_str();
            let mut seen = HashSet::new();
            while !parent.is_empty() && seen.insert(parent) {
                protected.insert(parent);
                parent = parents.get(parent).copied().unwrap_or("");
            }
        }
        for s in &mut sessions {
            if protected.contains(s.session_id.as_str()) {
                s.supports_delete = false;
            }
        }
    }

    sessions.sort_by(|left, right| {
        right
            .last_updated
            .cmp(&left.last_updated)
            .then_with(|| left.project_path.cmp(&right.project_path))
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    Ok(resolve_lineage(sessions))
}

fn load_opencode_sessions(index: &AliasIndex) -> Result<Vec<SessionRecord>> {
    let session_root = provider_session_root(ProviderKind::Opencode);
    let db_path = session_root.join("opencode.db");
    if !db_path.exists() {
        return Ok(Vec::new());
    }
    let mut sessions = load_opencode_sessions_from_db(&db_path, index)?;
    if Some(session_root.canonicalize()?)
        != ProviderKind::Opencode
            .default_session_root()
            .canonicalize()
            .ok()
    {
        // The native CLI does not understand the hub's session-root override.
        // An alternate database is browse-only, never a native delete target.
        for session in &mut sessions {
            session.supports_delete = false;
        }
    }
    Ok(sessions)
}

pub fn load_sessions(provider: ProviderKind, index: &AliasIndex) -> Result<Vec<SessionRecord>> {
    let mut sessions = load_provider_sessions(provider, index)?;
    crate::cache::compare_checkouts(provider, &mut sessions);
    Ok(sessions)
}

fn load_provider_sessions(
    provider: ProviderKind,
    index: &AliasIndex,
) -> Result<Vec<SessionRecord>> {
    if provider == ProviderKind::Antigravity {
        let mut git_cache = HashMap::new();
        return crate::antigravity::load(&provider_session_root(provider)).map(|conversations| {
            let sessions = conversations
                .into_iter()
                .map(|conversation| {
                    let alias = index.get_alias(provider, &conversation.id);
                    let pinned = index.is_pinned(provider, &conversation.id);
                    let mut session = new_session_record(
                        provider,
                        conversation.id,
                        conversation.updated,
                        conversation.updated,
                        conversation.workspace,
                        conversation.preview,
                        alias,
                        conversation.path,
                        String::new(),
                        false,
                        conversation.title,
                        String::new(),
                        &mut git_cache,
                    );
                    session.storage_bytes = conversation.storage_bytes;
                    session.supports_delete = !conversation.active;
                    session.pinned = pinned;
                    session.is_active = conversation.active;
                    session.turn_count = conversation.step_count;
                    session.model = conversation.model;
                    if conversation.depth > 0
                        && crate::antigravity::valid_id(&conversation.parent)
                        && conversation.parent != session.session_id
                    {
                        session.is_agent = true;
                        session.parent_session_id = conversation.parent;
                        session.agent_depth = conversation.depth;
                        session.agent_nickname = conversation.agent_name;
                    }
                    session
                })
                .collect();
            resolve_lineage(sessions)
        });
    }
    if provider == ProviderKind::Opencode {
        return load_opencode_sessions(index);
    }

    let session_root = provider_session_root(provider);
    if !session_root.exists() {
        return Ok(Vec::new());
    }

    let files = WalkDir::new(&session_root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| entry.path().extension().and_then(|value| value.to_str()) == Some("jsonl"))
        .map(|entry| entry.into_path())
        .collect::<Vec<_>>();

    let mut git_cache = HashMap::new();
    let history_path = (provider == ProviderKind::Claude).then(claude_history_path);
    let mut cache = SessionCache::load(provider, &session_root, history_path.as_deref());
    let history = if provider == ProviderKind::Claude {
        claude_history_index()?
    } else {
        HashMap::new()
    };
    let mut sessions = Vec::new();
    for file in files {
        let metadata = match fs::metadata(&file) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let session = if let Some(cached) = cache.get(&file, &metadata) {
            cached
        } else {
            let parsed = match provider {
                ProviderKind::Codex => read_codex_session_file(&file),
                ProviderKind::Claude => read_claude_session_file(&file, &history),
                ProviderKind::Opencode | ProviderKind::Antigravity => Ok(None),
            };
            let parsed = match parsed {
                Ok(parsed) => parsed,
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            // Never cache a parser result if the file was modified while read.
            if fs::metadata(&file).is_ok_and(|after| {
                after.len() == metadata.len() && after.modified().ok() == metadata.modified().ok()
            }) {
                cache.insert(&file, &metadata, parsed.clone());
            }
            parsed
        };
        if let Some(session) = session {
            sessions.push(session.into_record(provider, &file, index, &mut git_cache));
        }
    }
    cache.save();

    sessions.sort_by(|left, right| {
        right
            .last_updated
            .cmp(&left.last_updated)
            .then_with(|| left.project_path.cmp(&right.project_path))
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    Ok(resolve_lineage(sessions))
}

pub fn load_all_sessions() -> (Vec<SessionRecord>, Vec<(ProviderKind, String)>) {
    let mut results = Vec::new();
    let mut errors = Vec::new();
    std::thread::scope(|scope| {
        let handles = ProviderKind::all()
            .into_iter()
            .map(|provider| {
                scope.spawn(move || -> (ProviderKind, Result<Vec<SessionRecord>>) {
                    let loaded = AliasIndex::load(provider)
                        .and_then(|index| load_sessions(provider, &index));
                    (provider, loaded)
                })
            })
            .collect::<Vec<_>>();
        for handle in handles {
            match handle.join() {
                Ok((_, Ok(mut list))) => results.append(&mut list),
                Ok((provider, Err(err))) => errors.push((provider, format!("{err:#}"))),
                Err(_) => {}
            }
        }
    });
    results.sort_by(|left, right| {
        right
            .last_updated
            .cmp(&left.last_updated)
            .then_with(|| left.project_path.cmp(&right.project_path))
            .then_with(|| left.session_id.cmp(&right.session_id))
    });
    (results, errors)
}

fn resolve_lineage(mut sessions: Vec<SessionRecord>) -> Vec<SessionRecord> {
    let mut agents = HashMap::<(String, String), Option<String>>::new();
    for session in sessions
        .iter()
        .filter(|s| s.provider == ProviderKind::Claude && s.is_agent)
    {
        agents
            .entry((session.root_session_id.clone(), session.slug.clone()))
            .and_modify(|id| *id = None)
            .or_insert(Some(session.session_id.clone()));
    }
    for s in &mut sessions {
        if s.provider == ProviderKind::Claude
            && let Some(agent) = s.parent_session_id.strip_prefix("@agent:")
        {
            s.parent_session_id = agents
                .get(&(s.root_session_id.clone(), agent.to_string()))
                .and_then(Clone::clone)
                .unwrap_or_else(|| s.root_session_id.clone());
        }
    }
    let parents = sessions
        .iter()
        .map(|s| {
            (
                (s.provider, s.session_id.clone()),
                s.parent_session_id.clone(),
            )
        })
        .collect::<HashMap<_, _>>();
    for s in &mut sessions {
        if !s.is_agent || s.provider == ProviderKind::Codex {
            continue;
        }
        let mut visited = HashSet::from([s.session_id.clone()]);
        let mut parent = s.parent_session_id.clone();
        let mut depth = 0;
        while !parent.is_empty() {
            if visited.len() > 256 || !visited.insert(parent.clone()) {
                s.is_agent = false;
                s.parent_session_id.clear();
                s.root_session_id = s.session_id.clone();
                depth = 0;
                break;
            }
            depth += 1;
            s.root_session_id = parent.clone();
            parent = parents
                .get(&(s.provider, parent))
                .cloned()
                .unwrap_or_default();
        }
        s.agent_depth = depth;
    }
    sessions
}

pub fn display_sessions(sessions: &[SessionRecord]) -> Vec<DisplaySession> {
    let root_group_keys = sessions
        .iter()
        .filter(|session| !session.is_agent)
        .map(|session| {
            let key = session_group_key(session);
            ((session.provider, session.session_id.clone()), key)
        })
        .collect::<HashMap<_, _>>();
    let mut grouped = HashMap::<(ProviderKind, String), Vec<SessionRecord>>::new();
    for session in sessions {
        let own_key = session_group_key(session);
        let key = if session.is_agent {
            root_group_keys
                .get(&(session.provider, session.root_session_id.clone()))
                .cloned()
                .unwrap_or(own_key)
        } else {
            own_key
        };
        grouped
            .entry((session.provider, key))
            .or_default()
            .push(session.clone());
    }

    let mut ordered_projects = grouped
        .into_iter()
        .map(|((provider, group_key), mut items)| {
            items.sort_by(|left, right| {
                right
                    .last_updated
                    .cmp(&left.last_updated)
                    .then_with(|| left.session_id.cmp(&right.session_id))
            });
            let latest_time = items
                .first()
                .map(|item| item.last_updated)
                .unwrap_or_else(Local::now);
            let project_path = items
                .first()
                .map(|item| item.project_path.clone())
                .unwrap_or_default();
            (provider, group_key, latest_time, project_path, items)
        })
        .collect::<Vec<_>>();

    ordered_projects.sort_by(|left, right| {
        right
            .2
            .cmp(&left.2)
            .then_with(|| left.3.cmp(&right.3))
            .then_with(|| left.1.cmp(&right.1))
    });

    let mut display = Vec::new();
    let mut conversation_number = 0;
    for (_, group_key, _, _, items) in ordered_projects {
        for session in items {
            let is_generated_scan = session.provider == ProviderKind::Codex
                && security_scan_identity(&session.project_path).is_some();
            if !session.is_agent && !is_generated_scan {
                conversation_number += 1;
            }
            display.push(DisplaySession {
                group_key: group_key.clone(),
                display_number: if session.is_agent || is_generated_scan {
                    0
                } else {
                    conversation_number
                },
                session,
            });
        }
    }
    display
}

#[derive(Clone, Debug, Default)]
pub struct QueryContext<'a> {
    pub cwd_filter: Option<&'a str>,
    pub deep_matches: Option<&'a HashSet<(ProviderKind, String)>>,
    pub provider_filter: Option<ProviderKind>,
}

fn entry_matches_token(
    entry: &DisplaySession,
    token: &str,
    deep_matches: Option<&HashSet<(ProviderKind, String)>>,
) -> bool {
    let lower = token.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("title:")
        .or_else(|| lower.strip_prefix("t:"))
    {
        if rest.is_empty() {
            return true;
        }
        return entry
            .session
            .display_title
            .to_ascii_lowercase()
            .contains(rest)
            || entry
                .session
                .agent_nickname
                .to_ascii_lowercase()
                .contains(rest)
            || entry.session.agent_path.to_ascii_lowercase().contains(rest);
    }
    if let Some(rest) = lower
        .strip_prefix("repo:")
        .or_else(|| lower.strip_prefix("r:"))
    {
        if rest.is_empty() {
            return true;
        }
        return !entry.session.is_agent
            && (entry.session.repo_name.to_ascii_lowercase().contains(rest)
                || entry
                    .session
                    .project_name
                    .to_ascii_lowercase()
                    .contains(rest));
    }
    if let Some(rest) = lower
        .strip_prefix("branch:")
        .or_else(|| lower.strip_prefix("b:"))
    {
        if rest.is_empty() {
            return true;
        }
        return !entry.session.is_agent
            && entry
                .session
                .branch_display
                .to_ascii_lowercase()
                .contains(rest);
    }
    if let Some(rest) = lower
        .strip_prefix("provider:")
        .or_else(|| lower.strip_prefix("p:"))
    {
        if rest.is_empty() {
            return true;
        }
        return !entry.session.is_agent && entry.session.provider.matches_token(rest);
    }
    if let Some(rest) = lower
        .strip_prefix("in:")
        .or_else(|| lower.strip_prefix("grep:"))
    {
        if rest.is_empty() {
            return true;
        }
        if let Some(matches) = deep_matches {
            return matches.contains(&(entry.session.provider, entry.session.session_id.clone()));
        }
        return entry.session.preview.to_ascii_lowercase().contains(rest)
            || entry
                .session
                .display_title
                .to_ascii_lowercase()
                .contains(rest);
    }
    if let Some(rest) = lower.strip_prefix("is:") {
        return match rest {
            "pinned" | "pin" | "star" | "starred" => {
                !entry.session.is_agent && entry.session.pinned
            }
            "live" | "active" | "running" => !entry.session.is_agent && entry.session.is_active,
            "missing" | "broken" => !entry.session.is_agent && !entry.session.project_exists,
            _ => true,
        };
    }
    if let Some(rest) = lower.strip_prefix('#')
        && !rest.is_empty()
        && rest.chars().all(|ch| ch.is_ascii_digit())
    {
        return !entry.session.is_agent
            && entry.display_number > 0
            && entry.display_number.to_string().starts_with(rest);
    }

    if entry.session.is_agent {
        entry
            .session
            .agent_nickname
            .to_ascii_lowercase()
            .contains(&lower)
            || entry
                .session
                .agent_path
                .to_ascii_lowercase()
                .contains(&lower)
    } else {
        entry
            .session
            .project_name
            .to_ascii_lowercase()
            .contains(&lower)
            || entry
                .session
                .repo_name
                .to_ascii_lowercase()
                .contains(&lower)
            || entry
                .session
                .branch_display
                .to_ascii_lowercase()
                .contains(&lower)
            || entry
                .session
                .display_title
                .to_ascii_lowercase()
                .contains(&lower)
            || entry.session.preview.to_ascii_lowercase().contains(&lower)
            || entry.session.model.to_ascii_lowercase().contains(&lower)
            || entry
                .session
                .provider
                .short_code()
                .to_ascii_lowercase()
                .contains(&lower)
            || security_scan_identity(&entry.session.project_path)
                .is_some_and(|scan| scan.label.to_ascii_lowercase().contains(&lower))
    }
}

pub fn extract_deep_search_term(query: &str) -> Option<String> {
    let trimmed = query.trim();
    for token in trimmed.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("in:")
            .or_else(|| lower.strip_prefix("grep:"))
            && !rest.trim().is_empty()
        {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn path_matches_cwd(session: &SessionRecord, cwd: &str) -> bool {
    if cwd.trim().is_empty() {
        return true;
    }
    let norm_cwd = crate::paths::normalize_path(cwd).to_ascii_lowercase();
    let norm_proj = session.project_path.to_ascii_lowercase();
    let norm_repo = session.repo_root.to_ascii_lowercase();
    (!norm_proj.is_empty()
        && (norm_proj == norm_cwd
            || norm_proj.starts_with(&format!("{norm_cwd}/"))
            || norm_cwd.starts_with(&format!("{norm_proj}/"))))
        || (!norm_repo.is_empty()
            && (norm_repo == norm_cwd
                || norm_cwd.starts_with(&format!("{norm_repo}/"))
                || norm_repo.starts_with(&format!("{norm_cwd}/"))))
}

pub fn filter_display_sessions(sessions: &[SessionRecord], query: &str) -> Vec<DisplaySession> {
    filter_display_sessions_with_context(sessions, query, &QueryContext::default())
}

pub fn filter_display_sessions_with_context(
    sessions: &[SessionRecord],
    query: &str,
    ctx: &QueryContext<'_>,
) -> Vec<DisplaySession> {
    let scoped_sessions: Vec<SessionRecord>;
    let source = if let Some(provider) = ctx.provider_filter {
        scoped_sessions = sessions
            .iter()
            .filter(|s| s.provider == provider)
            .cloned()
            .collect();
        &scoped_sessions
    } else {
        sessions
    };
    let display = display_sessions(source);
    let normalized = query.trim().trim_matches('"').trim();

    let cwd_active = ctx.cwd_filter.filter(|c| !c.trim().is_empty());
    let apply_cwd = |list: Vec<DisplaySession>| -> Vec<DisplaySession> {
        let Some(cwd) = cwd_active else {
            return list;
        };
        let matching_roots = list
            .iter()
            .filter(|e| !e.session.is_agent && path_matches_cwd(&e.session, cwd))
            .map(|e| (e.session.provider, e.session.session_id.clone()))
            .collect::<HashSet<_>>();
        list.into_iter()
            .filter(|e| {
                if e.session.is_agent {
                    matching_roots
                        .contains(&(e.session.provider, e.session.root_session_id.clone()))
                        || path_matches_cwd(&e.session, cwd)
                } else {
                    matching_roots.contains(&(e.session.provider, e.session.session_id.clone()))
                }
            })
            .collect()
    };

    if normalized.is_empty() {
        return apply_cwd(display);
    }

    if normalized.chars().all(|ch| ch.is_ascii_digit()) {
        return apply_cwd(
            display
                .into_iter()
                .filter(|entry| {
                    !entry.session.is_agent
                        && entry.display_number > 0
                        && entry.display_number.to_string().starts_with(normalized)
                })
                .collect(),
        );
    }

    let lower = normalized.to_ascii_lowercase();
    let has_secondary_prefix = lower.split_whitespace().skip(1).any(|tok| {
        tok.starts_with("title:")
            || tok.starts_with("t:")
            || tok.starts_with("repo:")
            || tok.starts_with("r:")
            || tok.starts_with("branch:")
            || tok.starts_with("b:")
            || tok.starts_with("provider:")
            || tok.starts_with("p:")
            || tok.starts_with("in:")
            || tok.starts_with("grep:")
            || tok.starts_with("is:")
    });

    // Preserve exact multi-word phrase matching for single-prefix queries like `title:AG local alias`.
    let single_phrase = if !has_secondary_prefix {
        if let Some(rest) = lower
            .strip_prefix("title:")
            .or_else(|| lower.strip_prefix("t:"))
        {
            Some(("title", rest.trim().to_string()))
        } else if let Some(rest) = lower
            .strip_prefix("repo:")
            .or_else(|| lower.strip_prefix("r:"))
        {
            Some(("repo", rest.trim().to_string()))
        } else if let Some(rest) = lower
            .strip_prefix("branch:")
            .or_else(|| lower.strip_prefix("b:"))
        {
            Some(("branch", rest.trim().to_string()))
        } else {
            None
        }
    } else {
        None
    };

    let matched_ids = if let Some((mode, needle)) = single_phrase {
        if needle.is_empty() {
            return apply_cwd(display);
        }
        display
            .iter()
            .filter(|entry| match mode {
                "title" => {
                    entry
                        .session
                        .display_title
                        .to_ascii_lowercase()
                        .contains(&needle)
                        || entry
                            .session
                            .agent_nickname
                            .to_ascii_lowercase()
                            .contains(&needle)
                        || entry
                            .session
                            .agent_path
                            .to_ascii_lowercase()
                            .contains(&needle)
                }
                "repo" => {
                    !entry.session.is_agent
                        && entry
                            .session
                            .repo_name
                            .to_ascii_lowercase()
                            .contains(&needle)
                }
                "branch" => {
                    !entry.session.is_agent
                        && entry
                            .session
                            .branch_display
                            .to_ascii_lowercase()
                            .contains(&needle)
                }
                _ => false,
            })
            .map(|entry| (entry.session.provider, entry.session.session_id.clone()))
            .collect::<HashSet<_>>()
    } else {
        let tokens = normalized.split_whitespace().collect::<Vec<_>>();
        display
            .iter()
            .filter(|entry| {
                tokens
                    .iter()
                    .all(|tok| entry_matches_token(entry, tok, ctx.deep_matches))
            })
            .map(|entry| (entry.session.provider, entry.session.session_id.clone()))
            .collect::<HashSet<_>>()
    };

    let mut included_ids = matched_ids.clone();
    for entry in &display {
        let key = (entry.session.provider, entry.session.session_id.clone());
        if entry.session.is_agent && matched_ids.contains(&key) {
            included_ids.insert((
                entry.session.provider,
                entry.session.root_session_id.clone(),
            ));
            let mut parent_id = entry.session.parent_session_id.clone();
            while !parent_id.is_empty()
                && included_ids.insert((entry.session.provider, parent_id.clone()))
            {
                parent_id = display
                    .iter()
                    .find(|candidate| {
                        candidate.session.provider == entry.session.provider
                            && candidate.session.session_id == parent_id
                    })
                    .map(|candidate| candidate.session.parent_session_id.clone())
                    .unwrap_or_default();
            }
        }
    }

    apply_cwd(
        display
            .into_iter()
            .filter(|entry| {
                included_ids.contains(&(entry.session.provider, entry.session.session_id.clone()))
            })
            .collect(),
    )
}

pub fn find_session<'a>(
    sessions: &'a [DisplaySession],
    session_id: &str,
    provider: Option<ProviderKind>,
) -> Option<&'a DisplaySession> {
    let exact = sessions
        .iter()
        .filter(|entry| {
            entry.session.session_id == session_id
                && provider
                    .map(|p| entry.session.provider == p)
                    .unwrap_or(true)
        })
        .collect::<Vec<_>>();
    if exact.len() == 1 {
        return exact.first().copied();
    }

    let prefix = sessions
        .iter()
        .filter(|entry| {
            entry.session.session_id.starts_with(session_id)
                && provider
                    .map(|p| entry.session.provider == p)
                    .unwrap_or(true)
        })
        .collect::<Vec<_>>();
    if prefix.len() == 1 {
        return prefix.first().copied();
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Local;
    use rusqlite::Connection;
    use tempfile::tempdir;

    fn sample_session(name: &str, number: usize) -> SessionRecord {
        let now = Local::now();
        SessionRecord {
            provider: ProviderKind::Codex,
            provider_label: "Codex".to_string(),
            supports_delete: true,
            session_id: format!("session-{number}"),
            timestamp: now,
            timestamp_text: format_timestamp(now),
            last_updated: now,
            last_updated_text: format_timestamp(now),
            last_updated_age: format_relative_age(now),
            project_path: format!("/tmp/{name}"),
            project_key: format!("/tmp/{name}"),
            project_name: name.to_string(),
            repo_root: format!("/tmp/{name}"),
            git_checkout: None,
            checkout_change: None,
            repo_name: name.to_string(),
            branch_name: "main".to_string(),
            branch_display: "main".to_string(),
            is_detached_head: false,
            workspace_key: format!("{name}|main"),
            workspace_label: format!("{name} @ main"),
            file_path: PathBuf::from(format!("/tmp/{name}.jsonl")),
            file_modified: None,
            project_exists: false,
            alias: String::new(),
            preview: "preview text".to_string(),
            display_title: format!("title {number}"),
            slug: String::new(),
            storage_bytes: 2048,
            storage_size_is_estimate: false,
            is_agent: false,
            root_session_id: format!("session-{number}"),
            parent_session_id: String::new(),
            agent_depth: 0,
            agent_path: String::new(),
            agent_nickname: String::new(),
            pinned: false,
            is_active: false,
            model: String::new(),
            turn_count: 0,
        }
    }

    #[test]
    fn reads_codex_subagent_lineage() {
        let mut session = sample_session("alpha", 1);
        let meta = serde_json::json!({
            "session_id": "root-123",
            "source": {
                "subagent": {
                    "thread_spawn": {
                        "parent_thread_id": "parent-456",
                        "depth": 2,
                        "agent_path": "/root/review/security",
                        "agent_nickname": "Halley"
                    }
                }
            }
        });

        apply_codex_lineage(&mut session, &meta);

        assert!(session.is_agent);
        assert_eq!(session.root_session_id, "root-123");
        assert_eq!(session.parent_session_id, "parent-456");
        assert_eq!(session.agent_depth, 2);
        assert_eq!(session.agent_path, "/root/review/security");
        assert_eq!(session.agent_nickname, "Halley");
    }

    #[test]
    fn malformed_lineage_cannot_loop_and_missing_parents_remain_orphans() {
        let mut first = sample_session("alpha", 1);
        first.provider = ProviderKind::Opencode;
        first.is_agent = true;
        first.parent_session_id = "session-2".into();
        let mut second = sample_session("alpha", 2);
        second.provider = ProviderKind::Opencode;
        second.is_agent = true;
        second.parent_session_id = "session-1".into();
        let mut orphan = sample_session("alpha", 3);
        orphan.provider = ProviderKind::Opencode;
        orphan.is_agent = true;
        orphan.parent_session_id = "missing-root".into();
        let sessions = resolve_lineage(vec![first, second, orphan]);
        assert!(!sessions[0].is_agent && !sessions[1].is_agent);
        assert_eq!(sessions[0].root_session_id, sessions[0].session_id);
        assert!(sessions[2].is_agent);
        assert_eq!(sessions[2].root_session_id, "missing-root");
        assert_eq!(sessions[2].agent_depth, 1);
    }

    #[test]
    fn filters_title_queries() {
        let sessions = vec![sample_session("alpha", 1), sample_session("beta", 2)];
        let filtered = filter_display_sessions(&sessions, "title:title 2");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].session.project_name, "beta");
    }

    #[test]
    fn smart_multi_token_search_matches_titles_providers_pins_and_cwd() {
        let mut s1 = sample_session("atlas", 1);
        s1.display_title = "Add passkey sign-in flow".to_string();
        s1.provider = ProviderKind::Antigravity;
        s1.pinned = true;
        let mut s2 = sample_session("atlas", 2);
        s2.display_title = "Audit webhook signature check".to_string();
        s2.provider = ProviderKind::Codex;
        s2.is_active = true;
        let s3 = sample_session("orbit", 3);

        let all = vec![s1, s2, s3];
        // Plain title search without needing `title:` prefix.
        let by_title = filter_display_sessions(&all, "passkey");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].session.session_id, "session-1");

        // Multi-token AND across project + title.
        let multi = filter_display_sessions(&all, "atlas webhook");
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].session.session_id, "session-2");

        // Provider + pinned + live qualifiers.
        let pinned = filter_display_sessions(&all, "is:pinned");
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].session.session_id, "session-1");
        let live = filter_display_sessions(&all, "p:codex is:live");
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].session.session_id, "session-2");

        // CWD filter scopes to matching workspace path.
        let ctx = QueryContext {
            cwd_filter: Some("/tmp/orbit"),
            ..QueryContext::default()
        };
        let cwd_only = filter_display_sessions_with_context(&all, "", &ctx);
        assert_eq!(cwd_only.len(), 1);
        assert_eq!(cwd_only[0].session.project_name, "orbit");
    }

    #[test]
    fn agents_share_the_root_group_without_using_chat_numbers() {
        let root = sample_session("alpha", 1);
        let mut agent = sample_session("other-worktree", 2);
        agent.is_agent = true;
        agent.root_session_id = root.session_id.clone();
        agent.parent_session_id = root.session_id.clone();
        agent.agent_depth = 1;

        let display = display_sessions(&[root, agent]);
        let root = display
            .iter()
            .find(|entry| !entry.session.is_agent)
            .unwrap();
        let agent = display.iter().find(|entry| entry.session.is_agent).unwrap();
        assert_eq!(root.group_key, agent.group_key);
        assert_eq!(root.display_number, 1);
        assert_eq!(agent.display_number, 0);
    }

    #[test]
    fn recognizes_and_groups_generated_security_scan_workspaces() {
        assert!(security_scan_identity("/tmp/codex-security-scans-abc123").is_none());
        assert!(security_scan_identity("/tmp/codex-security-scans-abc123/repo").is_none());
        let identity = security_scan_identity(
            "/tmp/codex-security-scans-abc123/linux-x64/run-42/output/nested",
        )
        .expect("security scan identity");
        assert_eq!(identity.label, "linux-x64 · run-42");
        assert_eq!(
            identity.root_path,
            "/tmp/codex-security-scans-abc123/linux-x64/run-42"
        );

        let mut scan_root = sample_session("scan-root", 1);
        scan_root.project_path =
            "/tmp/codex-security-scans-abc123/linux-x64/run-42/output".to_string();
        scan_root.workspace_key = "output|main".to_string();
        let mut scan_agent = sample_session("scan-agent", 2);
        scan_agent.project_path =
            "/tmp/codex-security-scans-abc123/linux-x64/run-42/output/worktree".to_string();
        scan_agent.workspace_key = "different|main".to_string();
        scan_agent.is_agent = true;
        scan_agent.root_session_id = scan_root.session_id.clone();
        let normal = sample_session("normal", 3);

        let display = display_sessions(&[scan_root, scan_agent, normal]);
        let scan_entries = display
            .iter()
            .filter(|entry| entry.group_key.starts_with("security-scan:"))
            .collect::<Vec<_>>();
        assert_eq!(scan_entries.len(), 2);
        assert!(scan_entries.iter().all(|entry| entry.display_number == 0));
        assert_eq!(
            display
                .iter()
                .find(|entry| entry.session.project_name == "normal")
                .unwrap()
                .display_number,
            1
        );
    }

    #[test]
    fn resumed_chats_move_to_the_top_and_keep_numbers_aligned_with_rows() {
        let mut earlier = sample_session("z-project", 1);
        let mut newer = sample_session("a-project", 2);
        earlier.timestamp = Local::now() - chrono::Duration::days(30);
        earlier.last_updated = Local::now();
        newer.timestamp = Local::now() - chrono::Duration::days(1);
        newer.last_updated = newer.timestamp;
        let display = display_sessions(&[newer, earlier]);
        assert_eq!(display[0].session.session_id, "session-1");
        assert_eq!(display[0].display_number, 1);
        let rows = crate::browser::fzf_rows(
            &display,
            &display,
            &std::collections::BTreeSet::new(),
            false,
        );
        assert!(rows[0].contains("z-project"));
        assert!(rows[1].starts_with("S:codex:session-1\t1\t"));
    }

    #[test]
    fn agent_search_keeps_its_chat_and_ancestors_in_context() {
        let root = sample_session("narravita", 1);
        let mut parent = sample_session("narravita", 2);
        parent.is_agent = true;
        parent.root_session_id = root.session_id.clone();
        parent.parent_session_id = root.session_id.clone();
        parent.agent_path = "/root/release".to_string();
        parent.agent_nickname = "Ptolemy".to_string();
        let mut child = sample_session("narravita", 3);
        child.is_agent = true;
        child.root_session_id = root.session_id.clone();
        child.parent_session_id = parent.session_id.clone();
        child.agent_depth = 2;
        child.agent_path = "/root/release/server".to_string();
        child.agent_nickname = "Anscombe".to_string();

        let sessions = vec![root, parent, child];
        let project_match = filter_display_sessions(&sessions, "narravita");
        assert_eq!(project_match.len(), 1);
        assert!(!project_match[0].session.is_agent);

        let agent_match = filter_display_sessions(&sessions, "anscombe");
        assert_eq!(agent_match.len(), 3);
        assert!(
            agent_match
                .iter()
                .any(|entry| entry.session.agent_nickname == "Anscombe")
        );
        assert!(
            agent_match
                .iter()
                .any(|entry| entry.session.agent_nickname == "Ptolemy")
        );
        assert!(agent_match.iter().any(|entry| !entry.session.is_agent));
    }

    #[test]
    fn opencode_workspace_branch_metadata_is_optional() {
        for variant in [
            "recorded",
            "detached",
            "null",
            "modern",
            "no workspace",
            "no workspace id",
            "no session link",
        ] {
            let temp = tempdir().unwrap();
            let project = temp.path().join("project");
            let init = std::process::Command::new("git")
                .args(["init", "-b", "live-branch"])
                .arg(&project)
                .output()
                .unwrap();
            assert!(init.status.success());
            let path = temp.path().join("opencode.db");
            let conn = Connection::open(&path).unwrap();
            let link = if variant == "no session link" {
                ""
            } else {
                ", workspace_id TEXT DEFAULT 'workspace'"
            };
            conn.execute_batch(&format!("CREATE TABLE session (id TEXT PRIMARY KEY,slug TEXT,directory TEXT,title TEXT,time_created INTEGER,time_updated INTEGER,time_archived INTEGER{link});
                CREATE TABLE message (id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
                CREATE TABLE part (message_id TEXT,time_created INTEGER,data TEXT);")).unwrap();
            match variant {
                "recorded" | "detached" | "null" | "no session link" => {
                    conn.execute_batch("CREATE TABLE workspace (id TEXT PRIMARY KEY, branch TEXT)").unwrap();
                    let branch = match variant { "detached" => Some("HEAD"), "null" => None, _ => Some("recorded-branch") };
                    conn.execute("INSERT INTO workspace VALUES('workspace',?1)", [branch]).unwrap();
                }
                "modern" => conn.execute_batch("CREATE TABLE workspace(id TEXT PRIMARY KEY,provider TEXT,binding TEXT,created_at INTEGER,last_used_at INTEGER)").unwrap(),
                "no workspace id" => conn.execute_batch("CREATE TABLE workspace(provider TEXT,branch TEXT)").unwrap(),
                "no workspace" => {},
                _ => unreachable!(),
            }
            conn.execute("INSERT INTO session(id,slug,directory,title,time_created,time_updated) VALUES('chat','slug',?1,'Title',1,2)", [project.to_str().unwrap()]).unwrap();
            let before = fs::read(&path).unwrap();
            let rows = load_opencode_sessions_from_db(&path, &AliasIndex::default()).unwrap();
            assert_eq!(rows.len(), 1, "{variant}");
            assert_eq!(
                rows[0].branch_display,
                match variant {
                    "recorded" => "recorded-branch",
                    "detached" => "detached",
                    _ => "live-branch",
                },
                "{variant}"
            );
            assert_eq!(
                fs::read(path).unwrap(),
                before,
                "{variant}: browsing must not migrate or rewrite the store"
            );
        }
    }

    fn opencode_v2_fixture(root: &Path) -> Connection {
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let conn = Connection::open(root.join("opencode.db")).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL;
            CREATE TABLE workspace(id TEXT PRIMARY KEY,provider TEXT,binding TEXT,created_at INTEGER,last_used_at INTEGER);
            CREATE TABLE session_v2(id TEXT PRIMARY KEY,slug TEXT,directory TEXT,title TEXT,time_created INTEGER,time_updated INTEGER,time_archived INTEGER,parent_id TEXT,fork_session_id TEXT,workspace_id TEXT);
            CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,seq INTEGER,time_created INTEGER,data TEXT);
            CREATE TABLE session_part(message_id TEXT,session_id TEXT,ordinal INTEGER,type TEXT,time_created INTEGER,data TEXT);
            CREATE TABLE session(id TEXT PRIMARY KEY,slug TEXT,directory TEXT,title TEXT,time_created INTEGER,time_updated INTEGER,time_archived INTEGER,parent_id TEXT);
            INSERT INTO session VALUES('root','stale','','STALE_LEGACY_TITLE',1,999999,NULL,NULL),('legacy-only','gone','','DO_NOT_RESURRECT',1,999999,NULL,NULL);").unwrap();
        for (id, title, parent, fork, archived) in [
            ("root", None, None, None, None),
            ("child", Some("Audit agent"), Some("root"), None, None),
            (
                "archived",
                Some("Hidden child"),
                Some("child"),
                None,
                Some(99),
            ),
            ("fork", Some("Independent fork"), None, Some("root"), None),
        ] {
            conn.execute(
                "INSERT INTO session_v2 VALUES(?1,?1,?2,?3,1,2,?4,?5,?6,NULL)",
                rusqlite::params![id, project.to_str().unwrap(), title, archived, parent, fork],
            )
            .unwrap();
        }
        for (id, kind, seq, data) in [
            (
                "assistant",
                "assistant",
                0,
                r#"{"text":"DO_NOT_PREVIEW_ASSISTANT"}"#,
            ),
            ("broken", "user", 1, "{ damaged"),
            (
                "context",
                "user",
                2,
                r##"{"text":"# AGENTS.md instructions for the project"}"##,
            ),
            (
                "user",
                "user",
                3,
                r#"{"text":"Design the dashboard with a clear hierarchy"}"#,
            ),
            (
                "later",
                "user",
                4,
                r#"{"text":"This later request must not replace the first"}"#,
            ),
        ] {
            conn.execute(
                "INSERT INTO session_message VALUES(?1,'root',?2,?3,?4,?5)",
                rusqlite::params![id, kind, seq, 100 - seq, data],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn reads_current_opencode_v2_without_resurrecting_legacy_rows_or_losing_archive_protection() {
        let temp = tempdir().unwrap();
        let conn = opencode_v2_fixture(temp.path());
        let path = temp.path().join("opencode.db");
        let before = fs::read(&path).unwrap();
        let wal_before = fs::read(temp.path().join("opencode.db-wal")).unwrap();
        let rows = load_opencode_sessions_from_db(&path, &AliasIndex::default()).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(
            !rows
                .iter()
                .any(|s| matches!(s.session_id.as_str(), "legacy-only" | "archived"))
        );
        let root = rows.iter().find(|s| s.session_id == "root").unwrap();
        assert_eq!(root.preview, "Design the dashboard with a clear hierarchy");
        assert_eq!(root.display_title, root.preview);
        assert!(root.storage_bytes > 0);
        assert!(root.storage_size_is_estimate);
        assert!(!root.supports_delete);
        let child = rows.iter().find(|s| s.session_id == "child").unwrap();
        assert!(child.is_agent);
        assert_eq!(child.root_session_id, "root");
        assert!(!child.supports_delete);
        let fork = rows.iter().find(|s| s.session_id == "fork").unwrap();
        assert!(!fork.is_agent);
        assert!(fork.supports_delete);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            fs::read(temp.path().join("opencode.db-wal")).unwrap(),
            wal_before
        );
        let baseline = root.storage_bytes;
        conn.execute(
            "INSERT INTO session_part VALUES('assistant','root',0,'text',1,?1)",
            [r#"{"type":"text","text":"An assistant payload"}"#],
        )
        .unwrap();
        let mut aliases = AliasIndex::default();
        aliases.set_alias(ProviderKind::Opencode, "root", "My v2 alias");
        let rows = load_opencode_sessions_from_db(&path, &aliases).unwrap();
        let root = rows.iter().find(|s| s.session_id == "root").unwrap();
        assert_eq!(root.display_title, "My v2 alias");
        assert_eq!(
            root.storage_bytes,
            baseline
                + r#"{"type":"text","text":"An assistant payload"}"#.len() as u64
                + "My v2 alias".len() as u64
                - "Design the dashboard with a clear hierarchy".len() as u64
        );
    }

    #[test]
    fn handles_earlier_v2_without_parts_and_does_not_fall_back_to_stale_legacy_history() {
        let temp = tempdir().unwrap();
        let conn = opencode_v2_fixture(temp.path());
        conn.execute_batch("DROP TABLE session_part").unwrap();
        let path = temp.path().join("opencode.db");
        assert_eq!(
            load_opencode_sessions_from_db(&path, &AliasIndex::default())
                .unwrap()
                .len(),
            3
        );
        conn.execute_batch("UPDATE session_v2 SET time_archived=1")
            .unwrap();
        assert!(
            load_opencode_sessions_from_db(&path, &AliasIndex::default())
                .unwrap()
                .is_empty()
        );
        conn.execute_batch("DROP TABLE session_v2; CREATE TABLE session_v2(id TEXT)")
            .unwrap();
        let before = fs::read(&path).unwrap();
        let error = load_opencode_sessions_from_db(&path, &AliasIndex::default())
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .contains("unsupported OpenCode session_v2 schema")
        );
        assert_eq!(fs::read(path).unwrap(), before);
    }

    #[test]
    fn loads_opencode_sessions_from_sqlite() {
        let temp = tempdir().unwrap();
        let project_dir = temp.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        let db_path = temp.path().join("opencode.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "
            create table session (
                id text primary key,
                slug text not null,
                directory text not null,
                title text not null,
                time_created integer not null,
                time_updated integer not null,
                time_archived integer,
                workspace_id text
            );
            create table workspace (
                id text primary key,
                branch text
            );
            create table message (
                id text primary key,
                session_id text not null,
                time_created integer not null,
                data text not null
            );
            create table part (
                id text primary key,
                message_id text not null,
                time_created integer not null,
                data text not null
            );
            ",
        )
        .unwrap();
        conn.execute(
            "insert into workspace (id, branch) values (?1, ?2)",
            ("wrk_1", "main"),
        )
        .unwrap();
        conn.execute(
            "insert into session (id, slug, directory, title, time_created, time_updated, time_archived, workspace_id) values (?1, ?2, ?3, ?4, ?5, ?6, null, ?7)",
            (
                "ses_123",
                "quiet-river",
                project_dir.to_string_lossy().to_string(),
                "Helpful title",
                1_775_153_867_876_i64,
                1_775_155_435_118_i64,
                "wrk_1",
            ),
        )
        .unwrap();
        conn.execute(
            "insert into message (id, session_id, time_created, data) values (?1, ?2, ?3, ?4)",
            ("msg_1", "ses_123", 1_i64, r#"{"role":"user"}"#),
        )
        .unwrap();
        conn.execute(
            "insert into part (id, message_id, time_created, data) values (?1, ?2, ?3, ?4)",
            (
                "part_1",
                "msg_1",
                1_i64,
                r#"{"type":"text","text":"Build a striking landing page for this product"}"#,
            ),
        )
        .unwrap();

        let sessions = load_opencode_sessions_from_db(&db_path, &AliasIndex::default()).unwrap();
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.provider, ProviderKind::Opencode);
        assert_eq!(session.session_id, "ses_123");
        assert_eq!(session.display_title, "Helpful title");
        assert_eq!(
            session.preview,
            "Build a striking landing page for this product"
        );
        assert!(session.supports_delete);
        assert_eq!(session.branch_display, "main");
        assert!(session.storage_bytes > 0);
        assert!(session.storage_size_is_estimate);
        conn.execute_batch("ALTER TABLE session ADD COLUMN parent_id TEXT;
            INSERT INTO session (id,slug,directory,title,time_created,time_updated,workspace_id,parent_id)
            SELECT 'child','child-agent',directory,'Agent work',time_created,time_updated+1,workspace_id,'ses_123' FROM session WHERE id='ses_123'").unwrap();
        let sessions = load_opencode_sessions_from_db(&db_path, &AliasIndex::default()).unwrap();
        let child = sessions.iter().find(|s| s.session_id == "child").unwrap();
        assert!(child.is_agent);
        assert_eq!(child.root_session_id, "ses_123");
        assert_eq!(child.agent_depth, 1);
        let display = display_sessions(&sessions);
        assert_eq!(display[0].group_key, display[1].group_key);
        conn.execute_batch("INSERT INTO session (id,slug,directory,title,time_created,time_updated,time_archived,workspace_id,parent_id)
            SELECT 'archived','archived-agent',directory,'Archived agent',time_created,time_updated,1,workspace_id,'child' FROM session WHERE id='ses_123'").unwrap();
        let sessions = load_opencode_sessions_from_db(&db_path, &AliasIndex::default()).unwrap();
        assert_eq!(sessions.len(), 2);
        assert!(sessions.iter().all(|s| !s.supports_delete));
    }
}
