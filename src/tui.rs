use crate::cleanup::{CleanupGroup, CleanupPolicy, cleanup_groups};
use crate::config::AliasIndex;
use crate::formatting::{
    compress_text, format_bytes, format_compact_age, format_count, shorten_home_path,
    truncate_display_width,
};
use crate::provider::ProviderKind;
use crate::session::{
    DisplaySession, QueryContext, SessionRecord, display_sessions, extract_deep_search_term,
    filter_display_sessions_with_context, load_all_sessions, load_sessions, security_scan_identity,
};
use crate::transcript::{
    RichTranscript, TurnRole, build_handoff_markdown, copy_to_clipboard, deep_search_sessions,
    load_rich_transcript, resume_command_string, save_handoff_file,
};
use anyhow::{Context, Result};
use chrono::{Duration, Local};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Padding, Paragraph, Scrollbar, ScrollbarOrientation,
    ScrollbarState, Wrap,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, IsTerminal};
use std::path::Path;
use std::time::{Duration as StdDuration, Instant};
use unicode_width::UnicodeWidthStr;

// --- Palette: Obsidian Slate (Linear / Raycast inspired) ---
const BG_TOPBAR: Color = Color::Rgb(15, 23, 38);
const BG_GROUP: Color = Color::Rgb(20, 30, 46);
const BG_PIN_GROUP: Color = Color::Rgb(34, 30, 18);
const BG_SELECTED: Color = Color::Rgb(28, 50, 78);
const BG_MODAL: Color = Color::Rgb(15, 22, 36);
const BG_PILL: Color = Color::Rgb(30, 41, 59);
const BG_TOAST: Color = Color::Rgb(22, 46, 62);
const BG_TOAST_ERR: Color = Color::Rgb(69, 26, 30);

const BORDER_MUTED: Color = Color::Rgb(51, 65, 85);
const BORDER_ACTIVE: Color = Color::Rgb(56, 189, 248);
const BORDER_WARN: Color = Color::Rgb(248, 113, 113);
const BORDER_GOLD: Color = Color::Rgb(250, 204, 21);

const TEXT_PRIMARY: Color = Color::Rgb(241, 245, 249);
const TEXT_SECONDARY: Color = Color::Rgb(148, 163, 184);
const TEXT_MUTED: Color = Color::Rgb(100, 116, 139);

const ACCENT_CYAN: Color = Color::Rgb(103, 232, 249);
const ACCENT_SKY: Color = Color::Rgb(125, 211, 252);
const ACCENT_VIOLET: Color = Color::Rgb(196, 181, 253);
const ACCENT_GOLD: Color = Color::Rgb(250, 204, 21);
const ACCENT_LIVE: Color = Color::Rgb(74, 222, 128);
const HEAT_AMBER: Color = Color::Rgb(251, 191, 36);
const HEAT_CORAL: Color = Color::Rgb(248, 113, 113);

fn provider_colors(provider: ProviderKind) -> (Color, Color) {
    match provider {
        ProviderKind::Antigravity => (Color::Rgb(196, 181, 253), Color::Rgb(46, 33, 79)),
        ProviderKind::Codex => (Color::Rgb(110, 231, 183), Color::Rgb(16, 56, 46)),
        ProviderKind::Claude => (Color::Rgb(253, 186, 116), Color::Rgb(69, 39, 18)),
        ProviderKind::Opencode => (Color::Rgb(125, 211, 252), Color::Rgb(18, 52, 74)),
    }
}

fn age_color(timestamp: chrono::DateTime<Local>) -> Color {
    let delta = Local::now() - timestamp;
    if delta < Duration::hours(1) {
        ACCENT_LIVE
    } else if delta < Duration::days(1) {
        ACCENT_CYAN
    } else if delta < Duration::days(7) {
        Color::Rgb(203, 213, 225)
    } else {
        TEXT_MUTED
    }
}

fn size_color(bytes: u64) -> Color {
    if bytes >= 100 * 1024 * 1024 {
        HEAT_CORAL
    } else if bytes >= 10 * 1024 * 1024 {
        HEAT_AMBER
    } else {
        TEXT_MUTED
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProviderTab {
    All,
    Single(ProviderKind),
}

impl ProviderTab {
    const ORDER: [Self; 5] = [
        Self::All,
        Self::Single(ProviderKind::Antigravity),
        Self::Single(ProviderKind::Codex),
        Self::Single(ProviderKind::Claude),
        Self::Single(ProviderKind::Opencode),
    ];

    fn next(self) -> Self {
        let idx = Self::ORDER.iter().position(|t| *t == self).unwrap_or(0);
        Self::ORDER[(idx + 1) % Self::ORDER.len()]
    }

    fn prev(self) -> Self {
        let idx = Self::ORDER.iter().position(|t| *t == self).unwrap_or(0);
        Self::ORDER[(idx + Self::ORDER.len() - 1) % Self::ORDER.len()]
    }

    fn as_provider(self) -> Option<ProviderKind> {
        match self {
            Self::All => None,
            Self::Single(p) => Some(p),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Single(p) => p.short_code(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SortMode {
    Recent,
    Largest,
    MostAgents,
}

impl SortMode {
    fn next(self) -> Self {
        match self {
            Self::Recent => Self::Largest,
            Self::Largest => Self::MostAgents,
            Self::MostAgents => Self::Recent,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::Largest => "Largest",
            Self::MostAgents => "Agents",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GroupMode {
    Workspace,
    Project,
    Timeline,
}

impl GroupMode {
    fn next(self) -> Self {
        match self {
            Self::Workspace => Self::Project,
            Self::Project => Self::Timeline,
            Self::Timeline => Self::Workspace,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Workspace => "Workspace",
            Self::Project => "Project",
            Self::Timeline => "Timeline",
        }
    }
}

#[derive(Clone, Debug)]
pub enum TuiOutcome {
    Cancelled,
    Resume {
        provider: ProviderKind,
        session: SessionRecord,
    },
    NewChat {
        provider: ProviderKind,
        project_path: String,
    },
    OpenDir {
        project_path: String,
    },
}

#[derive(Clone, Debug)]
enum ListRow {
    PinnedHeader {
        count: usize,
    },
    WorkspaceHeader {
        group_id: String,
        label: String,
        branch: String,
        project_path: String,
        chat_count: usize,
        agent_count: usize,
        total_bytes: u64,
        size_is_estimate: bool,
        is_security_scan: bool,
        collapsed: bool,
        missing: bool,
        providers: Vec<ProviderKind>,
        latest_session: SessionRecord,
        member_keys: Vec<(ProviderKind, String)>,
    },
    SessionRow {
        entry: DisplaySession,
        agent_count: usize,
        expanded: bool,
        in_pinned_section: bool,
    },
    AgentRow {
        entry: DisplaySession,
        is_last_sibling: bool,
        is_orphan: bool,
    },
}

impl ListRow {
    fn stable_key(&self) -> String {
        match self {
            Self::PinnedHeader { .. } => "H:pinned".to_string(),
            Self::WorkspaceHeader { group_id, .. } => format!("W:{group_id}"),
            Self::SessionRow {
                entry,
                in_pinned_section,
                ..
            } => format!(
                "{}:{}:{}",
                if *in_pinned_section { "P" } else { "S" },
                entry.session.provider.name(),
                entry.session.session_id
            ),
            Self::AgentRow { entry, .. } => {
                format!(
                    "A:{}:{}",
                    entry.session.provider.name(),
                    entry.session.session_id
                )
            }
        }
    }

    fn is_selectable(&self) -> bool {
        !matches!(self, Self::PinnedHeader { .. })
    }
}

#[derive(Clone, Debug)]
struct Toast {
    text: String,
    is_error: bool,
    until: Instant,
}

#[derive(Clone, Debug)]
enum Modal {
    Rename {
        provider: ProviderKind,
        session_id: String,
        original_title: String,
        input: String,
    },
    ConfirmDelete {
        targets: Vec<SessionRecord>,
    },
    NewChat {
        project_path: String,
        workspace_label: String,
        selected_idx: usize,
    },
    Copy {
        session: SessionRecord,
        selected_idx: usize,
    },
    Handoff {
        session: SessionRecord,
        markdown: String,
        scroll: u16,
    },
    Cleanup {
        groups: Vec<(ProviderKind, CleanupGroup)>,
        marked: HashSet<String>,
        cursor: usize,
        include_chats: bool,
        confirm_input: Option<String>,
        recovery_bytes: u64,
        recovery_count: usize,
    },
    Help,
}

pub struct TuiOptions {
    pub initial_provider: Option<ProviderKind>,
    pub initial_query: String,
    pub cwd_filter: bool,
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode().context("enable raw terminal mode")?;
        let mut stderr = io::stderr();
        if let Err(err) = execute!(stderr, EnterAlternateScreen, EnableMouseCapture) {
            let _ = disable_raw_mode();
            return Err(err).context("enter alternate screen");
        }
        Ok(Self)
    }

    fn suspend(&self) {
        let mut stderr = io::stderr();
        let _ = execute!(stderr, DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }

    fn resume(&self) -> Result<()> {
        enable_raw_mode().context("re-enable raw terminal mode")?;
        let mut stderr = io::stderr();
        execute!(stderr, EnterAlternateScreen, EnableMouseCapture)
            .context("re-enter alternate screen")?;
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stderr = io::stderr();
        let _ = execute!(stderr, DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}

pub fn can_run_native_tui() -> bool {
    if std::env::var("AGENT_SESSION_HUB_UI").is_ok_and(|v| v.eq_ignore_ascii_case("fzf")) {
        return false;
    }
    io::stderr().is_terminal() && io::stdin().is_terminal()
}

struct AppState {
    all_sessions: Vec<SessionRecord>,
    loaded_all_providers: bool,
    active_tab: ProviderTab,
    sort_mode: SortMode,
    group_mode: GroupMode,
    query: String,
    cwd_path: String,
    cwd_only: bool,
    deep_grep_mode: bool,
    deep_matches: HashMap<(ProviderKind, String), String>,
    last_deep_needle: String,

    display_all: Vec<DisplaySession>,
    filtered_root_count: usize,
    rows: Vec<ListRow>,
    cursor: usize,
    list_scroll: usize,
    preview_scroll: u16,

    expanded_agents: BTreeSet<String>,
    collapsed_workspaces: BTreeSet<String>,
    marked: BTreeSet<(ProviderKind, String)>,

    transcript_cache: HashMap<(ProviderKind, String), RichTranscript>,
    modal: Option<Modal>,
    toast: Option<Toast>,
    notice_banner: Option<String>,

    // Hit-test rectangles updated on every draw for crisp mouse support.
    tab_rects: Vec<(Rect, ProviderTab)>,
    list_area: Rect,
    preview_area: Rect,
    last_click: Option<(Instant, usize)>,
}

impl AppState {
    fn new(options: TuiOptions, notice_banner: Option<String>) -> Result<Self> {
        let cwd_path = std::env::current_dir()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        let (active_tab, loaded_all_providers, all_sessions, load_warning) =
            match options.initial_provider {
                Some(provider) => {
                    let index = AliasIndex::load(provider)?;
                    let sessions = load_sessions(provider, &index)?;
                    (ProviderTab::Single(provider), false, sessions, None)
                }
                None => {
                    let (sessions, errors) = load_all_sessions();
                    let warn = if errors.is_empty() {
                        None
                    } else {
                        Some(format!(
                            "Skipped {}: {}",
                            errors[0].0.short_code(),
                            compress_text(&errors[0].1, 60)
                        ))
                    };
                    (ProviderTab::All, true, sessions, warn)
                }
            };

        let mut query = options.initial_query.trim().to_string();
        let mut cwd_only = options.cwd_filter;
        if query == "." {
            query.clear();
            cwd_only = true;
        }

        let mut state = Self {
            all_sessions,
            loaded_all_providers,
            active_tab,
            sort_mode: SortMode::Recent,
            group_mode: GroupMode::Workspace,
            query,
            cwd_path,
            cwd_only,
            deep_grep_mode: false,
            deep_matches: HashMap::new(),
            last_deep_needle: String::new(),
            display_all: Vec::new(),
            filtered_root_count: 0,
            rows: Vec::new(),
            cursor: 0,
            list_scroll: 0,
            preview_scroll: 0,
            expanded_agents: BTreeSet::new(),
            collapsed_workspaces: BTreeSet::new(),
            marked: BTreeSet::new(),
            transcript_cache: HashMap::new(),
            modal: None,
            toast: load_warning.map(|text| Toast {
                text,
                is_error: true,
                until: Instant::now() + StdDuration::from_secs(4),
            }),
            notice_banner,
            tab_rects: Vec::new(),
            list_area: Rect::default(),
            preview_area: Rect::default(),
            last_click: None,
        };
        state.refresh_deep_search_if_needed();
        state.rebuild_rows(None);
        Ok(state)
    }

    fn set_toast(&mut self, text: impl Into<String>, is_error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            is_error,
            until: Instant::now() + StdDuration::from_secs(3),
        });
    }

    fn ensure_all_providers_loaded(&mut self) {
        if self.loaded_all_providers {
            return;
        }
        let (sessions, errors) = load_all_sessions();
        self.all_sessions = sessions;
        self.loaded_all_providers = true;
        if let Some((provider, err)) = errors.first() {
            self.set_toast(
                format!(
                    "{} load warning: {}",
                    provider.short_code(),
                    compress_text(err, 50)
                ),
                true,
            );
        }
    }

    fn reload_sessions(&mut self) {
        let keep_key = self.selected_row().map(ListRow::stable_key);
        if self.loaded_all_providers {
            let (sessions, _) = load_all_sessions();
            self.all_sessions = sessions;
        } else if let ProviderTab::Single(p) = self.active_tab
            && let Ok(index) = AliasIndex::load(p)
            && let Ok(sessions) = load_sessions(p, &index)
        {
            self.all_sessions = sessions;
        }
        self.transcript_cache.clear();
        self.last_deep_needle.clear();
        self.refresh_deep_search_if_needed();
        self.rebuild_rows(keep_key.as_deref());
    }

    fn switch_tab(&mut self, tab: ProviderTab) {
        if tab != self.active_tab {
            if !self.loaded_all_providers {
                self.ensure_all_providers_loaded();
            }
            self.active_tab = tab;
            self.preview_scroll = 0;
            self.rebuild_rows(None);
        }
    }

    fn refresh_deep_search_if_needed(&mut self) {
        let explicit_term = extract_deep_search_term(&self.query);
        let effective_needle = if let Some(term) = explicit_term {
            term
        } else if self.deep_grep_mode && self.query.trim().len() >= 2 {
            self.query.trim().to_string()
        } else {
            String::new()
        };

        if effective_needle.is_empty() {
            self.deep_matches.clear();
            self.last_deep_needle.clear();
            return;
        }
        if effective_needle == self.last_deep_needle {
            return;
        }
        let scoped: Vec<SessionRecord> = match self.active_tab {
            ProviderTab::All => self.all_sessions.clone(),
            ProviderTab::Single(p) => self
                .all_sessions
                .iter()
                .filter(|s| s.provider == p)
                .cloned()
                .collect(),
        };
        self.deep_matches = deep_search_sessions(&scoped, &effective_needle);
        self.last_deep_needle = effective_needle;
    }

    fn effective_query_for_filter(&self) -> String {
        let trimmed = self.query.trim();
        if self.deep_grep_mode
            && !trimmed.is_empty()
            && !trimmed.contains("in:")
            && !trimmed.contains("grep:")
        {
            format!("in:{trimmed}")
        } else {
            trimmed.to_string()
        }
    }

    fn rebuild_rows(&mut self, preserve_key: Option<&str>) {
        let provider_filter = self.active_tab.as_provider();
        let scoped_sessions: Vec<SessionRecord> = match provider_filter {
            Some(p) => self
                .all_sessions
                .iter()
                .filter(|s| s.provider == p)
                .cloned()
                .collect(),
            None => self.all_sessions.clone(),
        };
        self.display_all = display_sessions(&scoped_sessions);

        let effective_query = self.effective_query_for_filter();
        let deep_keys: HashSet<(ProviderKind, String)> =
            self.deep_matches.keys().cloned().collect();
        let ctx = QueryContext {
            cwd_filter: self.cwd_only.then_some(self.cwd_path.as_str()),
            deep_matches: (!self.last_deep_needle.is_empty()).then_some(&deep_keys),
            provider_filter: None, // already scoped above so numbering stays 1..N per tab
        };
        let filtered =
            filter_display_sessions_with_context(&scoped_sessions, &effective_query, &ctx);
        self.filtered_root_count = filtered.iter().filter(|e| !e.session.is_agent).count();
        let reveal_agents = !effective_query.trim().is_empty();

        // Build lookup for all agents by (provider, root_session_id).
        let mut agents_by_root: HashMap<(ProviderKind, String), Vec<&DisplaySession>> =
            HashMap::new();
        for entry in &self.display_all {
            if entry.session.is_agent {
                agents_by_root
                    .entry((
                        entry.session.provider,
                        entry.session.root_session_id.clone(),
                    ))
                    .or_default()
                    .push(entry);
            }
        }
        let mut filtered_agents_by_root: HashMap<(ProviderKind, String), Vec<&DisplaySession>> =
            HashMap::new();
        for entry in &filtered {
            if entry.session.is_agent {
                filtered_agents_by_root
                    .entry((
                        entry.session.provider,
                        entry.session.root_session_id.clone(),
                    ))
                    .or_default()
                    .push(entry);
            }
        }

        let mut rows = Vec::new();

        // 1) Pinned section at top (if any visible root sessions are pinned).
        let mut pinned_roots: Vec<&DisplaySession> = filtered
            .iter()
            .filter(|e| !e.session.is_agent && e.session.pinned)
            .collect();
        pinned_roots.sort_by(|a, b| b.session.last_updated.cmp(&a.session.last_updated));
        if !pinned_roots.is_empty() {
            rows.push(ListRow::PinnedHeader {
                count: pinned_roots.len(),
            });
            for item in pinned_roots {
                let key = (item.session.provider, item.session.session_id.clone());
                let agents = agents_by_root.get(&key).map(Vec::as_slice).unwrap_or(&[]);
                rows.push(ListRow::SessionRow {
                    entry: item.clone(),
                    agent_count: agents.len(),
                    expanded: false,
                    in_pinned_section: true,
                });
            }
        }

        // Helper to push a root chat and its expanded agent tree.
        let push_root_and_agents =
            |rows: &mut Vec<ListRow>, item: &DisplaySession, expanded_agents: &BTreeSet<String>| {
                let key = (item.session.provider, item.session.session_id.clone());
                let all_agents = agents_by_root.get(&key).map(Vec::as_slice).unwrap_or(&[]);
                let filtered_agents = filtered_agents_by_root
                    .get(&key)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let expand_key = format!(
                    "{}:{}",
                    item.session.provider.name(),
                    item.session.session_id
                );
                let explicitly_expanded = expanded_agents.contains(&expand_key);
                let expanded =
                    explicitly_expanded || (reveal_agents && !filtered_agents.is_empty());

                rows.push(ListRow::SessionRow {
                    entry: item.clone(),
                    agent_count: all_agents.len(),
                    expanded,
                    in_pinned_section: false,
                });

                if expanded {
                    let visible = if explicitly_expanded {
                        all_agents
                    } else {
                        filtered_agents
                    };
                    let mut emitted = BTreeSet::new();
                    push_agent_tree_rows(rows, visible, &item.session.session_id, &mut emitted);
                    for leftover in visible {
                        if emitted.insert(leftover.session.session_id.clone()) {
                            rows.push(ListRow::AgentRow {
                                entry: (*leftover).clone(),
                                is_last_sibling: true,
                                is_orphan: false,
                            });
                        }
                    }
                }
            };

        if self.group_mode == GroupMode::Timeline {
            let mut roots: Vec<&DisplaySession> =
                filtered.iter().filter(|e| !e.session.is_agent).collect();
            sort_session_refs(&mut roots, self.sort_mode, &agents_by_root);
            for item in roots {
                push_root_and_agents(&mut rows, item, &self.expanded_agents);
            }
        } else {
            // Group by workspace (merged across AIs!) or by project/repo.
            let group_id_for = |entry: &DisplaySession| -> String {
                if entry.group_key.starts_with("security-scan:") {
                    return entry.group_key.clone();
                }
                match self.group_mode {
                    GroupMode::Workspace => entry.group_key.clone(),
                    GroupMode::Project => {
                        if !entry.session.repo_root.is_empty() {
                            entry.session.repo_root.to_ascii_lowercase()
                        } else {
                            entry.session.project_key.clone()
                        }
                    }
                    GroupMode::Timeline => String::new(),
                }
            };

            let mut all_groups: BTreeMap<String, Vec<&DisplaySession>> = BTreeMap::new();
            for entry in &self.display_all {
                all_groups
                    .entry(group_id_for(entry))
                    .or_default()
                    .push(entry);
            }
            let mut filtered_groups: BTreeMap<String, Vec<&DisplaySession>> = BTreeMap::new();
            for entry in &filtered {
                filtered_groups
                    .entry(group_id_for(entry))
                    .or_default()
                    .push(entry);
            }

            let mut ordered: Vec<(String, Vec<&DisplaySession>)> =
                filtered_groups.into_iter().collect();
            ordered.sort_by(|(ka, items_a), (kb, items_b)| {
                let all_a = all_groups.get(ka).unwrap_or(items_a);
                let all_b = all_groups.get(kb).unwrap_or(items_b);
                match self.sort_mode {
                    SortMode::Recent => {
                        let ta = all_a.iter().map(|e| e.session.last_updated).max();
                        let tb = all_b.iter().map(|e| e.session.last_updated).max();
                        tb.cmp(&ta).then_with(|| ka.cmp(kb))
                    }
                    SortMode::Largest => {
                        let ba: u64 = all_a.iter().map(|e| e.session.storage_bytes).sum();
                        let bb: u64 = all_b.iter().map(|e| e.session.storage_bytes).sum();
                        bb.cmp(&ba).then_with(|| ka.cmp(kb))
                    }
                    SortMode::MostAgents => {
                        let aa = all_a.iter().filter(|e| e.session.is_agent).count();
                        let ab = all_b.iter().filter(|e| e.session.is_agent).count();
                        ab.cmp(&aa).then_with(|| ka.cmp(kb))
                    }
                }
            });

            for (group_id, items) in ordered {
                let all_items = all_groups.get(&group_id).unwrap_or(&items);
                let is_scan = group_id.starts_with("security-scan:");
                let representative = all_items
                    .iter()
                    .copied()
                    .find(|e| !e.session.is_agent)
                    .or_else(|| all_items.first().copied())
                    .unwrap_or(items[0]);
                let latest = all_items
                    .iter()
                    .copied()
                    .filter(|e| !e.session.is_agent)
                    .max_by_key(|e| e.session.last_updated)
                    .unwrap_or(representative);
                let scan_id = security_scan_identity(&representative.session.project_path);
                let label = if let Some(scan) = &scan_id {
                    format!("Security scan · {}", scan.label)
                } else if !representative.session.repo_name.is_empty() {
                    representative.session.repo_name.clone()
                } else {
                    representative.session.project_name.clone()
                };
                let branch = if scan_id.is_some() || self.group_mode == GroupMode::Project {
                    String::new()
                } else {
                    representative.session.branch_display.clone()
                };
                let project_path = scan_id
                    .as_ref()
                    .map(|s| s.root_path.clone())
                    .unwrap_or_else(|| representative.session.project_path.clone());
                let chat_count = all_items.iter().filter(|e| !e.session.is_agent).count();
                let agent_count = all_items.len() - chat_count;
                let total_bytes: u64 = all_items.iter().map(|e| e.session.storage_bytes).sum();
                let size_is_estimate = all_items.iter().any(|e| e.session.storage_size_is_estimate);
                let providers = {
                    let mut set = BTreeSet::new();
                    for e in all_items {
                        set.insert(e.session.provider);
                    }
                    set.into_iter().collect::<Vec<_>>()
                };
                let scan_expanded = self.expanded_agents.contains(&format!("scan:{group_id}"));
                let ws_collapsed = if is_scan {
                    !scan_expanded && !reveal_agents
                } else {
                    self.collapsed_workspaces.contains(&group_id) && !reveal_agents
                };
                let member_keys = all_items
                    .iter()
                    .map(|e| (e.session.provider, e.session.session_id.clone()))
                    .collect();

                rows.push(ListRow::WorkspaceHeader {
                    group_id: group_id.clone(),
                    label,
                    branch,
                    project_path,
                    chat_count,
                    agent_count,
                    total_bytes,
                    size_is_estimate,
                    is_security_scan: is_scan,
                    collapsed: ws_collapsed,
                    missing: !representative.session.project_exists,
                    providers,
                    latest_session: latest.session.clone(),
                    member_keys,
                });

                if ws_collapsed {
                    continue;
                }

                let mut roots: Vec<&DisplaySession> = items
                    .iter()
                    .copied()
                    .filter(|e| !e.session.is_agent)
                    .collect();
                sort_session_refs(&mut roots, self.sort_mode, &agents_by_root);
                for item in roots {
                    push_root_and_agents(&mut rows, item, &self.expanded_agents);
                }

                // Include orphan agents whose root session is gone.
                let known_roots: HashSet<(ProviderKind, &str)> = all_items
                    .iter()
                    .filter(|e| !e.session.is_agent)
                    .map(|e| (e.session.provider, e.session.session_id.as_str()))
                    .collect();
                for orphan in items.iter().copied().filter(|e| {
                    e.session.is_agent
                        && !known_roots
                            .contains(&(e.session.provider, e.session.root_session_id.as_str()))
                }) {
                    rows.push(ListRow::AgentRow {
                        entry: orphan.clone(),
                        is_last_sibling: true,
                        is_orphan: true,
                    });
                }
            }
        }

        self.rows = rows;
        if let Some(key) = preserve_key
            && let Some(pos) = self.rows.iter().position(|r| r.stable_key() == key)
        {
            self.cursor = pos;
        } else if self.cursor >= self.rows.len() {
            self.cursor = self.rows.len().saturating_sub(1);
        }
        // Skip non-selectable pinned header if landed on it.
        if self
            .rows
            .get(self.cursor)
            .is_some_and(|r| !r.is_selectable())
        {
            if let Some(next) = self.rows.iter().position(ListRow::is_selectable) {
                self.cursor = next;
            }
        }
    }

    fn selected_row(&self) -> Option<&ListRow> {
        self.rows.get(self.cursor)
    }

    fn selected_session_record(&self) -> Option<&SessionRecord> {
        match self.selected_row()? {
            ListRow::PinnedHeader { .. } => None,
            ListRow::WorkspaceHeader { latest_session, .. } => Some(latest_session),
            ListRow::SessionRow { entry, .. } | ListRow::AgentRow { entry, .. } => {
                Some(&entry.session)
            }
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        if self.rows.is_empty() {
            self.cursor = 0;
            return;
        }
        let len = self.rows.len() as isize;
        let mut next = (self.cursor as isize + delta).clamp(0, len - 1) as usize;
        if self.rows.get(next).is_some_and(|r| !r.is_selectable()) {
            let step: isize = if delta >= 0 { 1 } else { -1 };
            let candidate = (next as isize + step).clamp(0, len - 1) as usize;
            if self.rows.get(candidate).is_some_and(ListRow::is_selectable) {
                next = candidate;
            }
        }
        if next != self.cursor {
            self.cursor = next;
            self.preview_scroll = 0;
        }
    }

    fn toggle_expand_selected(&mut self, force_expand: Option<bool>) {
        let Some(row) = self.selected_row().cloned() else {
            return;
        };
        let keep_key = row.stable_key();
        match row {
            ListRow::WorkspaceHeader {
                group_id,
                is_security_scan,
                ..
            } => {
                if is_security_scan {
                    let key = format!("scan:{group_id}");
                    match force_expand {
                        Some(true) => {
                            self.expanded_agents.insert(key);
                        }
                        Some(false) => {
                            self.expanded_agents.remove(&key);
                        }
                        None => {
                            if !self.expanded_agents.remove(&key) {
                                self.expanded_agents.insert(key);
                            }
                        }
                    }
                } else {
                    match force_expand {
                        Some(true) => {
                            self.collapsed_workspaces.remove(&group_id);
                        }
                        Some(false) => {
                            self.collapsed_workspaces.insert(group_id);
                        }
                        None => {
                            if !self.collapsed_workspaces.remove(&group_id) {
                                self.collapsed_workspaces.insert(group_id);
                            }
                        }
                    }
                }
            }
            ListRow::SessionRow {
                entry,
                agent_count,
                in_pinned_section,
                ..
            } => {
                if in_pinned_section || agent_count == 0 {
                    return;
                }
                let key = format!(
                    "{}:{}",
                    entry.session.provider.name(),
                    entry.session.session_id
                );
                match force_expand {
                    Some(true) => {
                        self.expanded_agents.insert(key);
                    }
                    Some(false) => {
                        self.expanded_agents.remove(&key);
                    }
                    None => {
                        if !self.expanded_agents.remove(&key) {
                            self.expanded_agents.insert(key);
                        }
                    }
                }
            }
            ListRow::AgentRow { entry, .. } => {
                if force_expand == Some(false) || force_expand.is_none() {
                    let key = format!(
                        "{}:{}",
                        entry.session.provider.name(),
                        entry.session.root_session_id
                    );
                    self.expanded_agents.remove(&key);
                    let parent_key = format!(
                        "S:{}:{}",
                        entry.session.provider.name(),
                        entry.session.root_session_id
                    );
                    self.rebuild_rows(Some(&parent_key));
                    return;
                }
            }
            ListRow::PinnedHeader { .. } => return,
        }
        self.rebuild_rows(Some(&keep_key));
    }

    fn toggle_mark_selected(&mut self) {
        let Some(row) = self.selected_row().cloned() else {
            return;
        };
        match row {
            ListRow::SessionRow { entry, .. } | ListRow::AgentRow { entry, .. } => {
                let key = (entry.session.provider, entry.session.session_id);
                if !self.marked.remove(&key) {
                    self.marked.insert(key);
                }
                self.move_cursor(1);
            }
            ListRow::WorkspaceHeader { member_keys, .. } => {
                let all_marked = member_keys.iter().all(|k| self.marked.contains(k));
                if all_marked {
                    for k in member_keys {
                        self.marked.remove(&k);
                    }
                } else {
                    for k in member_keys {
                        self.marked.insert(k);
                    }
                }
            }
            ListRow::PinnedHeader { .. } => {}
        }
    }

    fn toggle_pin_selected(&mut self) {
        let Some(session) = self.selected_session_record().cloned() else {
            return;
        };
        if session.is_agent {
            self.set_toast("Pin the parent conversation instead of an agent", true);
            return;
        }
        let keep_key = self.selected_row().map(ListRow::stable_key);
        match AliasIndex::load(session.provider).and_then(|mut idx| {
            let pinned = idx.toggle_pinned(session.provider, &session.session_id);
            idx.save(session.provider)?;
            Ok(pinned)
        }) {
            Ok(pinned) => {
                for s in &mut self.all_sessions {
                    if s.provider == session.provider && s.session_id == session.session_id {
                        s.pinned = pinned;
                    }
                }
                self.rebuild_rows(keep_key.as_deref());
                self.set_toast(
                    if pinned {
                        format!("★ Pinned \"{}\"", compress_text(&session.display_title, 40))
                    } else {
                        format!("Unpinned \"{}\"", compress_text(&session.display_title, 40))
                    },
                    false,
                );
            }
            Err(err) => self.set_toast(format!("Pin failed: {err:#}"), true),
        }
    }

    fn reset_alias_selected(&mut self) {
        let Some(session) = self.selected_session_record().cloned() else {
            return;
        };
        if session.alias.is_empty() {
            self.set_toast("No custom alias set on this chat", false);
            return;
        }
        match AliasIndex::load(session.provider).and_then(|mut idx| {
            idx.remove_alias(session.provider, &session.session_id);
            idx.save(session.provider)
        }) {
            Ok(()) => {
                self.reload_sessions();
                self.set_toast("Alias reset to original title", false);
            }
            Err(err) => self.set_toast(format!("Reset failed: {err:#}"), true),
        }
    }

    fn open_rename_modal(&mut self) {
        let Some(session) = self.selected_session_record().cloned() else {
            return;
        };
        self.modal = Some(Modal::Rename {
            provider: session.provider,
            session_id: session.session_id,
            original_title: session.display_title,
            input: session.alias,
        });
    }

    fn open_delete_modal(&mut self) {
        let mut selected_keys = Vec::new();
        if !self.marked.is_empty() {
            selected_keys.extend(self.marked.iter().cloned());
        } else if let Some(row) = self.selected_row() {
            match row {
                ListRow::WorkspaceHeader { member_keys, .. } => {
                    selected_keys.extend(member_keys.iter().cloned());
                }
                ListRow::SessionRow { entry, .. } | ListRow::AgentRow { entry, .. } => {
                    selected_keys.push((entry.session.provider, entry.session.session_id.clone()));
                }
                ListRow::PinnedHeader { .. } => return,
            }
        }
        if selected_keys.is_empty() {
            return;
        }

        // Include connected agents for every selected root chat (and descendants for non-Codex).
        let mut target_keys: HashSet<(ProviderKind, String)> = selected_keys.into_iter().collect();
        let initial_roots: Vec<(ProviderKind, String)> = self
            .all_sessions
            .iter()
            .filter(|s| !s.is_agent && target_keys.contains(&(s.provider, s.session_id.clone())))
            .map(|s| (s.provider, s.session_id.clone()))
            .collect();
        for (prov, root_id) in initial_roots {
            for s in &self.all_sessions {
                if s.provider == prov && s.is_agent && s.root_session_id == root_id {
                    target_keys.insert((s.provider, s.session_id.clone()));
                }
            }
        }
        // Cascade descendants for non-Codex agents.
        loop {
            let before = target_keys.len();
            for s in &self.all_sessions {
                if s.provider != ProviderKind::Codex
                    && s.is_agent
                    && target_keys.contains(&(s.provider, s.parent_session_id.clone()))
                {
                    target_keys.insert((s.provider, s.session_id.clone()));
                }
            }
            if target_keys.len() == before {
                break;
            }
        }

        let targets: Vec<SessionRecord> = self
            .all_sessions
            .iter()
            .filter(|s| target_keys.contains(&(s.provider, s.session_id.clone())))
            .cloned()
            .collect();
        if targets.is_empty() {
            return;
        }
        self.modal = Some(Modal::ConfirmDelete { targets });
    }

    fn open_new_chat_modal(&mut self) {
        let (project_path, workspace_label, default_provider) = match self.selected_row() {
            Some(ListRow::WorkspaceHeader {
                project_path,
                label,
                latest_session,
                ..
            }) => (project_path.clone(), label.clone(), latest_session.provider),
            Some(ListRow::SessionRow { entry, .. } | ListRow::AgentRow { entry, .. }) => (
                entry.session.project_path.clone(),
                entry.session.workspace_label.clone(),
                entry.session.provider,
            ),
            _ => (
                self.cwd_path.clone(),
                shorten_home_path(&self.cwd_path),
                self.active_tab
                    .as_provider()
                    .unwrap_or(ProviderKind::Antigravity),
            ),
        };
        let order = [
            ProviderKind::Antigravity,
            ProviderKind::Codex,
            ProviderKind::Claude,
            ProviderKind::Opencode,
        ];
        let selected_idx = order
            .iter()
            .position(|p| *p == default_provider)
            .unwrap_or(0);
        self.modal = Some(Modal::NewChat {
            project_path,
            workspace_label,
            selected_idx,
        });
    }

    fn open_copy_modal(&mut self) {
        let Some(session) = self.selected_session_record().cloned() else {
            return;
        };
        self.modal = Some(Modal::Copy {
            session,
            selected_idx: 0,
        });
    }

    fn open_handoff_modal(&mut self) {
        let Some(session) = self.selected_session_record().cloned() else {
            return;
        };
        let tx = self.get_or_load_transcript(&session).clone();
        let markdown = build_handoff_markdown(&session, &tx);
        self.modal = Some(Modal::Handoff {
            session,
            markdown,
            scroll: 0,
        });
    }

    fn open_cleanup_modal(&mut self, include_chats: bool) {
        let policy = CleanupPolicy {
            include_chats,
            ..CleanupPolicy::default()
        };
        let now = Local::now();
        let providers: Vec<ProviderKind> = match self.active_tab {
            ProviderTab::All => ProviderKind::all().to_vec(),
            ProviderTab::Single(p) => vec![p],
        };
        let mut groups = Vec::new();
        for prov in &providers {
            let list: Vec<SessionRecord> = self
                .all_sessions
                .iter()
                .filter(|s| s.provider == *prov)
                .cloned()
                .collect();
            for group in cleanup_groups(&list, &policy, now) {
                groups.push((*prov, group));
            }
        }
        groups.sort_by(|a, b| b.1.storage_bytes.cmp(&a.1.storage_bytes));
        let (recovery_bytes, recovery_count) = recovery_storage_stats(&providers);
        self.modal = Some(Modal::Cleanup {
            groups,
            marked: HashSet::new(),
            cursor: 0,
            include_chats,
            confirm_input: None,
            recovery_bytes,
            recovery_count,
        });
    }

    fn get_or_load_transcript(&mut self, session: &SessionRecord) -> &RichTranscript {
        let key = (session.provider, session.session_id.clone());
        self.transcript_cache
            .entry(key)
            .or_insert_with(|| load_rich_transcript(session))
    }

    fn resolve_resume_target(&self) -> Option<&SessionRecord> {
        let selected = self.selected_session_record()?;
        if !matches!(self.selected_row(), Some(ListRow::AgentRow { .. })) {
            return Some(selected);
        }
        // Resume connected root chat when selecting an agent.
        self.all_sessions
            .iter()
            .find(|s| {
                s.provider == selected.provider
                    && !s.is_agent
                    && s.session_id == selected.root_session_id
            })
            .or(Some(selected))
    }

    fn resume_selected(&mut self) -> Option<TuiOutcome> {
        if self.marked.len() > 1 {
            self.set_toast(
                "Resume supports 1 chat. Press Ctrl-D to delete marked or Esc/Tab to clear",
                true,
            );
            return None;
        }
        let session = self.resolve_resume_target()?;
        if session.provider == ProviderKind::Claude && session.is_agent {
            self.set_toast(
                "Parent Claude chat is missing; orphan agent cannot be resumed alone",
                true,
            );
            return None;
        }
        if !session.project_path.is_empty() && !Path::new(&session.project_path).is_dir() {
            self.set_toast(
                format!(
                    "Workspace directory missing: {}",
                    shorten_home_path(&session.project_path)
                ),
                true,
            );
            return None;
        }
        if session.checkout_changed_since_preview() {
            self.last_click = None;
            self.reload_sessions();
            self.set_toast("Workspace changed. Review before opening.", true);
            return None;
        }
        Some(TuiOutcome::Resume {
            provider: session.provider,
            session: session.clone(),
        })
    }

    fn provider_counts(&self) -> (usize, HashMap<ProviderKind, usize>, u64, usize) {
        let mut counts: HashMap<ProviderKind, usize> = HashMap::new();
        let mut total_chats = 0usize;
        let mut total_bytes = 0u64;
        let mut live_count = 0usize;
        for s in &self.all_sessions {
            total_bytes = total_bytes.saturating_add(s.storage_bytes);
            if !s.is_agent {
                total_chats += 1;
                *counts.entry(s.provider).or_insert(0) += 1;
                if s.is_active {
                    live_count += 1;
                }
            }
        }
        (total_chats, counts, total_bytes, live_count)
    }
}

fn recovery_storage_stats(providers: &[ProviderKind]) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut count = 0usize;
    for prov in providers {
        if !matches!(prov, ProviderKind::Claude | ProviderKind::Antigravity) {
            continue;
        }
        let root = crate::local_store::recovery_root(*prov);
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                count += 1;
                for name in ["history.tar.gz", "manifest.json"] {
                    if let Ok(meta) = std::fs::metadata(path.join(name)) {
                        bytes = bytes.saturating_add(meta.len());
                    }
                }
            }
        }
    }
    (bytes, count)
}

fn sort_session_refs(
    roots: &mut Vec<&DisplaySession>,
    sort_mode: SortMode,
    agents_by_root: &HashMap<(ProviderKind, String), Vec<&DisplaySession>>,
) {
    roots.sort_by(|a, b| match sort_mode {
        SortMode::Recent => b
            .session
            .last_updated
            .cmp(&a.session.last_updated)
            .then_with(|| a.session.session_id.cmp(&b.session.session_id)),
        SortMode::Largest => {
            let a_bytes = a.session.storage_bytes
                + agents_by_root
                    .get(&(a.session.provider, a.session.session_id.clone()))
                    .map(|v| v.iter().map(|x| x.session.storage_bytes).sum::<u64>())
                    .unwrap_or(0);
            let b_bytes = b.session.storage_bytes
                + agents_by_root
                    .get(&(b.session.provider, b.session.session_id.clone()))
                    .map(|v| v.iter().map(|x| x.session.storage_bytes).sum::<u64>())
                    .unwrap_or(0);
            b_bytes
                .cmp(&a_bytes)
                .then_with(|| b.session.last_updated.cmp(&a.session.last_updated))
        }
        SortMode::MostAgents => {
            let a_cnt = agents_by_root
                .get(&(a.session.provider, a.session.session_id.clone()))
                .map_or(0, Vec::len);
            let b_cnt = agents_by_root
                .get(&(b.session.provider, b.session.session_id.clone()))
                .map_or(0, Vec::len);
            b_cnt
                .cmp(&a_cnt)
                .then_with(|| b.session.last_updated.cmp(&a.session.last_updated))
        }
    });
}

fn push_agent_tree_rows(
    rows: &mut Vec<ListRow>,
    items: &[&DisplaySession],
    parent_id: &str,
    emitted: &mut BTreeSet<String>,
) {
    let mut children: Vec<&DisplaySession> = items
        .iter()
        .copied()
        .filter(|item| item.session.is_agent && item.session.parent_session_id == parent_id)
        .collect();
    children.sort_by(|a, b| b.session.last_updated.cmp(&a.session.last_updated));
    let total = children.len();
    for (idx, child) in children.into_iter().enumerate() {
        if !emitted.insert(child.session.session_id.clone()) {
            continue;
        }
        rows.push(ListRow::AgentRow {
            entry: child.clone(),
            is_last_sibling: idx + 1 == total,
            is_orphan: false,
        });
        push_agent_tree_rows(rows, items, &child.session.session_id, emitted);
    }
}

pub fn run_tui(options: TuiOptions, notice_banner: Option<String>) -> Result<TuiOutcome> {
    let mut state = AppState::new(options, notice_banner)?;
    let guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stderr());
    let mut terminal = Terminal::new(backend).context("initialize ratatui terminal")?;
    terminal.clear()?;

    loop {
        if let Some(toast) = &state.toast
            && Instant::now() >= toast.until
        {
            state.toast = None;
        }

        // Pre-warm transcript for currently highlighted session before rendering.
        if let Some(session) = state.selected_session_record().cloned() {
            let _ = state.get_or_load_transcript(&session);
        }

        terminal.draw(|frame| render(frame, &mut state))?;

        if !event::poll(StdDuration::from_millis(120))? {
            continue;
        }

        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if let Some(outcome) = handle_key(&mut state, key, &guard, &mut terminal)? {
                    return Ok(outcome);
                }
            }
            Event::Mouse(mouse) => {
                if let Some(outcome) = handle_mouse(&mut state, mouse)? {
                    return Ok(outcome);
                }
            }
            Event::Resize(_, _) => {}
            _ => {}
        }
    }
}

fn handle_mouse(state: &mut AppState, mouse: MouseEvent) -> Result<Option<TuiOutcome>> {
    if state.modal.is_some() {
        return Ok(None);
    }
    let col = mouse.column;
    let row = mouse.row;
    let in_rect = |r: Rect| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height;

    match mouse.kind {
        MouseEventKind::ScrollDown => {
            if in_rect(state.preview_area) {
                state.preview_scroll = state.preview_scroll.saturating_add(3);
            } else {
                state.move_cursor(3);
            }
        }
        MouseEventKind::ScrollUp => {
            if in_rect(state.preview_area) {
                state.preview_scroll = state.preview_scroll.saturating_sub(3);
            } else {
                state.move_cursor(-3);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            // Check provider tab clicks first.
            for (rect, tab) in state.tab_rects.clone() {
                if in_rect(rect) {
                    state.switch_tab(tab);
                    return Ok(None);
                }
            }
            // Check list row clicks.
            let inner_y = state.list_area.y.saturating_add(1);
            let inner_h = state.list_area.height.saturating_sub(2);
            if col >= state.list_area.x
                && col < state.list_area.x + state.list_area.width
                && row >= inner_y
                && row < inner_y + inner_h
            {
                let clicked_idx = state.list_scroll + (row - inner_y) as usize;
                if let Some(clicked_row) = state.rows.get(clicked_idx)
                    && clicked_row.is_selectable()
                {
                    let now = Instant::now();
                    let is_double = state.last_click.is_some_and(|(t, idx)| {
                        idx == clicked_idx && now.duration_since(t) < StdDuration::from_millis(380)
                    });
                    state.cursor = clicked_idx;
                    state.preview_scroll = 0;
                    state.last_click = Some((now, clicked_idx));
                    if is_double {
                        return Ok(state.resume_selected());
                    }
                }
            }
        }
        _ => {}
    }
    Ok(None)
}

fn handle_key(
    state: &mut AppState,
    key: KeyEvent,
    guard: &TerminalGuard,
    terminal: &mut Terminal<CrosstermBackend<io::Stderr>>,
) -> Result<Option<TuiOutcome>> {
    if state.modal.is_some() {
        return handle_modal_key(state, key, guard, terminal);
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    // Ctrl+C always exits cleanly.
    if ctrl && key.code == KeyCode::Char('c') {
        return Ok(Some(TuiOutcome::Cancelled));
    }

    match key.code {
        KeyCode::Esc => {
            if !state.query.is_empty() || state.deep_grep_mode || state.cwd_only {
                state.query.clear();
                state.deep_grep_mode = false;
                state.cwd_only = false;
                state.refresh_deep_search_if_needed();
                state.rebuild_rows(None);
                return Ok(None);
            }
            return Ok(Some(TuiOutcome::Cancelled));
        }
        KeyCode::Enter => return Ok(state.resume_selected()),
        KeyCode::Down => {
            if shift {
                state.preview_scroll = state.preview_scroll.saturating_add(3);
            } else {
                state.move_cursor(1);
            }
        }
        KeyCode::Up => {
            if shift {
                state.preview_scroll = state.preview_scroll.saturating_sub(3);
            } else {
                state.move_cursor(-1);
            }
        }
        KeyCode::PageDown => {
            if shift || alt {
                state.preview_scroll = state.preview_scroll.saturating_add(10);
            } else {
                state.move_cursor(12);
            }
        }
        KeyCode::PageUp => {
            if shift || alt {
                state.preview_scroll = state.preview_scroll.saturating_sub(10);
            } else {
                state.move_cursor(-12);
            }
        }
        KeyCode::Home => {
            state.cursor = 0;
            state.move_cursor(0);
        }
        KeyCode::End => {
            if !state.rows.is_empty() {
                state.cursor = state.rows.len() - 1;
                state.preview_scroll = 0;
            }
        }
        KeyCode::Right => state.toggle_expand_selected(Some(true)),
        KeyCode::Left => state.toggle_expand_selected(Some(false)),
        KeyCode::Tab => state.toggle_mark_selected(),
        KeyCode::BackTab => {
            let next = state.active_tab.next();
            state.switch_tab(next);
        }
        KeyCode::F(1) => state.modal = Some(Modal::Help),
        KeyCode::F(2) => {
            state.ensure_all_providers_loaded();
            state.open_cleanup_modal(false);
        }
        KeyCode::F(5) => {
            state.reload_sessions();
            state.set_toast("Refreshed sessions from disk", false);
        }
        KeyCode::Backspace => {
            if !state.query.is_empty() {
                state.query.pop();
                state.refresh_deep_search_if_needed();
                state.rebuild_rows(None);
            }
        }
        KeyCode::Char('a') if ctrl => state.toggle_expand_selected(None),
        KeyCode::Char('j') if ctrl => state.move_cursor(1),
        KeyCode::Char('k') if ctrl => {
            // Ctrl-K opens Storage Cleanup Dashboard; Alt-K scrolls preview up.
            state.open_cleanup_modal(false);
        }
        KeyCode::Char('j') if alt => {
            state.preview_scroll = state.preview_scroll.saturating_add(3);
        }
        KeyCode::Char('k') if alt => {
            state.preview_scroll = state.preview_scroll.saturating_sub(3);
        }
        KeyCode::Char('p') if ctrl => {
            let next = if shift {
                state.active_tab.prev()
            } else {
                state.active_tab.next()
            };
            state.switch_tab(next);
        }
        KeyCode::Char('u') if ctrl => {
            state.query.clear();
            state.refresh_deep_search_if_needed();
            state.rebuild_rows(None);
        }
        KeyCode::Char('b') if ctrl => state.toggle_pin_selected(),
        KeyCode::Char('e') if ctrl => state.open_rename_modal(),
        KeyCode::Char('r') if ctrl => state.reset_alias_selected(),
        KeyCode::Char('d') if ctrl => state.open_delete_modal(),
        KeyCode::Char('n') if ctrl => state.open_new_chat_modal(),
        KeyCode::Char('y') if ctrl => state.open_copy_modal(),
        KeyCode::Char('x') if ctrl => state.open_handoff_modal(),
        KeyCode::Char('s') if ctrl => {
            let keep_key = state.selected_row().map(ListRow::stable_key);
            state.sort_mode = state.sort_mode.next();
            state.rebuild_rows(keep_key.as_deref());
            state.set_toast(format!("Sorted by {}", state.sort_mode.label()), false);
        }
        KeyCode::Char('g') if ctrl => {
            let keep_key = state.selected_row().map(ListRow::stable_key);
            state.group_mode = state.group_mode.next();
            state.rebuild_rows(keep_key.as_deref());
            state.set_toast(format!("View: {}", state.group_mode.label()), false);
        }
        KeyCode::Char('f') if ctrl => {
            state.deep_grep_mode = !state.deep_grep_mode;
            state.last_deep_needle.clear();
            state.refresh_deep_search_if_needed();
            state.rebuild_rows(None);
            state.set_toast(
                if state.deep_grep_mode {
                    "Deep Transcript Grep ON — type to search inside full conversations"
                } else {
                    "Deep Transcript Grep OFF"
                },
                false,
            );
        }
        KeyCode::Char('w') if ctrl => {
            state.cwd_only = !state.cwd_only;
            state.rebuild_rows(None);
            state.set_toast(
                if state.cwd_only {
                    format!(
                        "Filtered to current folder: {}",
                        shorten_home_path(&state.cwd_path)
                    )
                } else {
                    "Showing all workspaces".to_string()
                },
                false,
            );
        }
        KeyCode::Char('o') if ctrl => {
            if let Some(session) = state.selected_session_record()
                && !session.project_path.is_empty()
            {
                if !session.project_exists {
                    state.set_toast("Workspace directory no longer exists on disk", true);
                } else {
                    return Ok(Some(TuiOutcome::OpenDir {
                        project_path: session.project_path.clone(),
                    }));
                }
            }
        }
        KeyCode::Char('?') if !ctrl && !alt && state.query.is_empty() => {
            state.modal = Some(Modal::Help);
        }
        KeyCode::Char('[') if !ctrl && !alt && state.query.is_empty() => {
            let prev = state.active_tab.prev();
            state.switch_tab(prev);
        }
        KeyCode::Char(']') if !ctrl && !alt && state.query.is_empty() => {
            let next = state.active_tab.next();
            state.switch_tab(next);
        }
        KeyCode::Char(ch) if !ctrl && !alt => {
            state.query.push(ch);
            state.refresh_deep_search_if_needed();
            state.rebuild_rows(None);
        }
        _ => {}
    }
    Ok(None)
}

fn handle_modal_key(
    state: &mut AppState,
    key: KeyEvent,
    guard: &TerminalGuard,
    terminal: &mut Terminal<CrosstermBackend<io::Stderr>>,
) -> Result<Option<TuiOutcome>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if ctrl && key.code == KeyCode::Char('c') {
        state.modal = None;
        return Ok(None);
    }

    let modal = state.modal.take();
    let Some(mut modal) = modal else {
        return Ok(None);
    };

    match &mut modal {
        Modal::Help => {
            if matches!(
                key.code,
                KeyCode::Esc
                    | KeyCode::Enter
                    | KeyCode::Char('q')
                    | KeyCode::Char('?')
                    | KeyCode::F(1)
            ) {
                return Ok(None);
            }
            state.modal = Some(modal);
        }
        Modal::Rename {
            provider,
            session_id,
            input,
            ..
        } => match key.code {
            KeyCode::Esc => return Ok(None),
            KeyCode::Enter => {
                let p = *provider;
                let id = session_id.clone();
                let new_alias = input.trim().to_string();
                match AliasIndex::load(p).and_then(|mut idx| {
                    idx.set_alias(p, &id, &new_alias);
                    idx.save(p)
                }) {
                    Ok(()) => {
                        state.reload_sessions();
                        state.set_toast(
                            if new_alias.is_empty() {
                                "Alias cleared".to_string()
                            } else {
                                format!("Renamed to \"{new_alias}\"")
                            },
                            false,
                        );
                    }
                    Err(err) => state.set_toast(format!("Rename failed: {err:#}"), true),
                }
                return Ok(None);
            }
            KeyCode::Backspace => {
                input.pop();
                state.modal = Some(modal);
            }
            KeyCode::Char('u') if ctrl => {
                input.clear();
                state.modal = Some(modal);
            }
            KeyCode::Char(c) if !ctrl => {
                input.push(c);
                state.modal = Some(modal);
            }
            _ => state.modal = Some(modal),
        },
        Modal::ConfirmDelete { targets } => match key.code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => return Ok(None),
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                let targets = targets.clone();
                let mut by_provider: BTreeMap<ProviderKind, Vec<SessionRecord>> = BTreeMap::new();
                for t in targets {
                    by_provider.entry(t.provider).or_default().push(t);
                }
                let mut deleted_total = 0usize;
                let mut errors = Vec::new();
                let needs_tty = by_provider
                    .get(&ProviderKind::Antigravity)
                    .is_some_and(|_| {
                        crate::provider_process::writers(ProviderKind::Antigravity)
                            .map(|w| !w.is_empty())
                            .unwrap_or(false)
                    });
                if needs_tty {
                    guard.suspend();
                }
                for (prov, list) in by_provider {
                    match crate::app::execute_tui_delete(prov, &list) {
                        Ok(n) => deleted_total += n,
                        Err(err) => errors.push(format!("{}: {err:#}", prov.short_code())),
                    }
                }
                if needs_tty {
                    guard.resume()?;
                    terminal.clear()?;
                }
                state.marked.clear();
                state.reload_sessions();
                if errors.is_empty() {
                    if deleted_total > 0 {
                        state.set_toast(
                            format!(
                                "Deleted {} from local history",
                                format_count(deleted_total, "session")
                            ),
                            false,
                        );
                    } else {
                        state.set_toast("Deletion cancelled", false);
                    }
                } else {
                    state.set_toast(errors.join(" · "), true);
                }
                return Ok(None);
            }
            _ => state.modal = Some(modal),
        },
        Modal::NewChat {
            project_path,
            selected_idx,
            ..
        } => {
            let order = [
                ProviderKind::Antigravity,
                ProviderKind::Codex,
                ProviderKind::Claude,
                ProviderKind::Opencode,
            ];
            match key.code {
                KeyCode::Esc => return Ok(None),
                KeyCode::Down | KeyCode::Char('j') => {
                    *selected_idx = (*selected_idx + 1) % order.len();
                    state.modal = Some(modal);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *selected_idx = (*selected_idx + order.len() - 1) % order.len();
                    state.modal = Some(modal);
                }
                KeyCode::Char(d @ '1'..='4') => {
                    let idx = (d as usize) - ('1' as usize);
                    let prov = order[idx];
                    if !project_path.is_empty() && !Path::new(project_path.as_str()).exists() {
                        state.set_toast("Workspace directory does not exist on disk", true);
                        return Ok(None);
                    }
                    return Ok(Some(TuiOutcome::NewChat {
                        provider: prov,
                        project_path: project_path.clone(),
                    }));
                }
                KeyCode::Enter => {
                    let prov = order[*selected_idx];
                    if !project_path.is_empty() && !Path::new(project_path.as_str()).exists() {
                        state.set_toast("Workspace directory does not exist on disk", true);
                        return Ok(None);
                    }
                    return Ok(Some(TuiOutcome::NewChat {
                        provider: prov,
                        project_path: project_path.clone(),
                    }));
                }
                _ => state.modal = Some(modal),
            }
        }
        Modal::Copy {
            session,
            selected_idx,
        } => {
            let execute_copy = |state: &mut AppState, session: &SessionRecord, idx: usize| {
                let (label, payload) = match idx {
                    0 => ("resume command", resume_command_string(session)),
                    1 => ("session ID", session.session_id.clone()),
                    2 => ("workspace path", session.project_path.clone()),
                    3 => {
                        let tx = state.get_or_load_transcript(session);
                        if tx.last_assistant.is_empty() {
                            state.set_toast("No assistant reply found in transcript", true);
                            return;
                        }
                        ("last assistant reply", tx.last_assistant.clone())
                    }
                    _ => {
                        let tx = state.get_or_load_transcript(session).clone();
                        ("handoff markdown", build_handoff_markdown(session, &tx))
                    }
                };
                match copy_to_clipboard(&payload) {
                    Ok(via) => state.set_toast(format!("✓ Copied {label} ({via})"), false),
                    Err(err) => state.set_toast(format!("Copy failed: {err:#}"), true),
                }
            };
            match key.code {
                KeyCode::Esc => return Ok(None),
                KeyCode::Down | KeyCode::Char('j') => {
                    *selected_idx = (*selected_idx + 1) % 5;
                    state.modal = Some(modal);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *selected_idx = (*selected_idx + 4) % 5;
                    state.modal = Some(modal);
                }
                KeyCode::Char(d @ '1'..='5') => {
                    let idx = (d as usize) - ('1' as usize);
                    execute_copy(state, session, idx);
                    return Ok(None);
                }
                KeyCode::Enter => {
                    execute_copy(state, session, *selected_idx);
                    return Ok(None);
                }
                _ => state.modal = Some(modal),
            }
        }
        Modal::Handoff {
            session,
            markdown,
            scroll,
        } => {
            let order = [
                ProviderKind::Antigravity,
                ProviderKind::Codex,
                ProviderKind::Claude,
                ProviderKind::Opencode,
            ];
            match key.code {
                KeyCode::Esc => return Ok(None),
                KeyCode::Down | KeyCode::Char('j') => {
                    *scroll = scroll.saturating_add(2);
                    state.modal = Some(modal);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *scroll = scroll.saturating_sub(2);
                    state.modal = Some(modal);
                }
                KeyCode::Char('c') | KeyCode::Char('C') | KeyCode::Enter => {
                    match copy_to_clipboard(markdown) {
                        Ok(via) => state.set_toast(
                            format!("✓ Handoff Markdown copied ({via}) — paste into any AI"),
                            false,
                        ),
                        Err(err) => state.set_toast(format!("Copy failed: {err:#}"), true),
                    }
                    return Ok(None);
                }
                KeyCode::Char('s') | KeyCode::Char('S') => {
                    match save_handoff_file(session, markdown) {
                        Ok(path) => {
                            let display = path.display().to_string();
                            let _ = copy_to_clipboard(&display);
                            state.set_toast(format!("✓ Saved handoff: {display}"), false);
                            return Ok(None);
                        }
                        Err(err) => {
                            state.set_toast(format!("Save failed: {err:#}"), true);
                            return Ok(None);
                        }
                    }
                }
                KeyCode::Char(d @ '1'..='4') => {
                    let target_provider = order[(d as usize) - ('1' as usize)];
                    let _ = copy_to_clipboard(markdown);
                    return Ok(Some(TuiOutcome::NewChat {
                        provider: target_provider,
                        project_path: session.project_path.clone(),
                    }));
                }
                _ => state.modal = Some(modal),
            }
        }
        Modal::Cleanup {
            groups,
            marked,
            cursor,
            include_chats,
            confirm_input,
            ..
        } => {
            if let Some(buf) = confirm_input {
                match key.code {
                    KeyCode::Esc => {
                        *confirm_input = None;
                        state.modal = Some(modal);
                    }
                    KeyCode::Backspace => {
                        buf.pop();
                        state.modal = Some(modal);
                    }
                    KeyCode::Enter => {
                        if buf.trim() == "DELETE" {
                            let mut by_provider: BTreeMap<ProviderKind, Vec<SessionRecord>> =
                                BTreeMap::new();
                            for (prov, grp) in groups.iter() {
                                if marked.contains(&grp.key) {
                                    let ids: HashSet<&str> =
                                        grp.session_ids.iter().map(String::as_str).collect();
                                    for s in &state.all_sessions {
                                        if s.provider == *prov
                                            && ids.contains(s.session_id.as_str())
                                        {
                                            by_provider.entry(*prov).or_default().push(s.clone());
                                        }
                                    }
                                }
                            }
                            let mut removed = 0usize;
                            let mut errs = Vec::new();
                            for (prov, list) in by_provider {
                                match crate::app::execute_tui_cleanup(prov, &list) {
                                    Ok(n) => removed += n,
                                    Err(err) => {
                                        errs.push(format!("{}: {err:#}", prov.short_code()))
                                    }
                                }
                            }
                            state.reload_sessions();
                            if errs.is_empty() {
                                state.set_toast(
                                    format!(
                                        "✓ Cleanup removed {}",
                                        format_count(removed, "session")
                                    ),
                                    false,
                                );
                            } else {
                                state.set_toast(errs.join(" · "), true);
                            }
                            return Ok(None);
                        } else {
                            state.set_toast("Type DELETE in uppercase to confirm cleanup", true);
                            state.modal = Some(modal);
                        }
                    }
                    KeyCode::Char(c) if !ctrl => {
                        buf.push(c);
                        state.modal = Some(modal);
                    }
                    _ => state.modal = Some(modal),
                }
            } else {
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => return Ok(None),
                    KeyCode::Down | KeyCode::Char('j') => {
                        if !groups.is_empty() {
                            *cursor = (*cursor + 1).min(groups.len() - 1);
                        }
                        state.modal = Some(modal);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        *cursor = cursor.saturating_sub(1);
                        state.modal = Some(modal);
                    }
                    KeyCode::Char(' ') | KeyCode::Tab => {
                        if let Some((_, g)) = groups.get(*cursor) {
                            if !marked.remove(&g.key) {
                                marked.insert(g.key.clone());
                            }
                            if *cursor + 1 < groups.len() {
                                *cursor += 1;
                            }
                        }
                        state.modal = Some(modal);
                    }
                    KeyCode::Char('a') => {
                        if marked.len() == groups.len() {
                            marked.clear();
                        } else {
                            for (_, g) in groups.iter() {
                                marked.insert(g.key.clone());
                            }
                        }
                        state.modal = Some(modal);
                    }
                    KeyCode::Char('c') => {
                        let next_chats = !*include_chats;
                        state.open_cleanup_modal(next_chats);
                        return Ok(None);
                    }
                    KeyCode::Enter => {
                        if marked.is_empty() {
                            state.set_toast("Press Space to mark groups first", false);
                            state.modal = Some(modal);
                        } else {
                            *confirm_input = Some(String::new());
                            state.modal = Some(modal);
                        }
                    }
                    _ => state.modal = Some(modal),
                }
            }
        }
    }

    Ok(None)
}

// --- Rendering ---

fn render(frame: &mut ratatui::Frame<'_>, state: &mut AppState) {
    let area = frame.area();
    if area.width < 20 || area.height < 8 {
        return;
    }

    // Keep at least one selectable row above the comparison in short terminals.
    let compact = area.height < 11
        && state
            .resolve_resume_target()
            .is_some_and(|s| s.checkout_change.is_some());
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(if compact && area.height == 8 { 0 } else { 1 }),
            Constraint::Length(if compact { 1 } else { 3 }),
            Constraint::Min(5),    // Main split workspace
            Constraint::Length(1), // Footer keybind / toast dock
        ])
        .split(area);

    render_top_bar(frame, chunks[0], state);
    if compact {
        frame.render_widget(Paragraph::new(format!(" ❯ {}", state.query)), chunks[1]);
    } else {
        render_search_bar(frame, chunks[1], state);
    }
    render_main_split(frame, chunks[2], state);
    render_footer(frame, chunks[3], state);

    if let Some(modal) = &state.modal {
        render_modal(frame, area, modal);
    }
}

fn render_top_bar(frame: &mut ratatui::Frame<'_>, area: Rect, state: &mut AppState) {
    let (total_chats, counts, total_bytes, live_count) = state.provider_counts();
    state.tab_rects.clear();

    let mut spans = vec![
        Span::styled(
            " ◈ HUB ",
            Style::default()
                .fg(ACCENT_CYAN)
                .bg(BG_TOPBAR)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(BG_TOPBAR)),
    ];
    let mut x_cursor = area.x + 8;

    for tab in ProviderTab::ORDER {
        let count_text = match tab {
            ProviderTab::All => {
                if state.loaded_all_providers {
                    format!(" {total_chats}")
                } else {
                    String::new()
                }
            }
            ProviderTab::Single(p) => {
                if state.loaded_all_providers || state.active_tab == tab {
                    format!(" {}", counts.get(&p).copied().unwrap_or(0))
                } else {
                    String::new()
                }
            }
        };
        let label = format!(" {}{} ", tab.label(), count_text);
        let width = label.width() as u16;
        state
            .tab_rects
            .push((Rect::new(x_cursor, area.y, width, 1), tab));
        x_cursor = x_cursor.saturating_add(width + 1);

        let is_active = state.active_tab == tab;
        let style = if is_active {
            match tab {
                ProviderTab::All => Style::default()
                    .fg(Color::Rgb(15, 23, 42))
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
                ProviderTab::Single(p) => {
                    let (fg, bg) = provider_colors(p);
                    Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD)
                }
            }
        } else {
            Style::default().fg(TEXT_SECONDARY).bg(BG_TOPBAR)
        };
        spans.push(Span::styled(label, style));
        spans.push(Span::styled(" ", Style::default().bg(BG_TOPBAR)));
    }

    // Right-side summary metrics.
    let mut right_spans = Vec::new();
    if let Some(notice) = &state.notice_banner {
        right_spans.push(Span::styled(
            format!(" ↑ {notice} "),
            Style::default().fg(ACCENT_GOLD).bg(BG_TOPBAR),
        ));
        right_spans.push(Span::styled(
            "· ",
            Style::default().fg(TEXT_MUTED).bg(BG_TOPBAR),
        ));
    }
    if live_count > 0 {
        right_spans.push(Span::styled(
            format!("● {live_count} live "),
            Style::default()
                .fg(ACCENT_LIVE)
                .bg(BG_TOPBAR)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::styled(
            "· ",
            Style::default().fg(TEXT_MUTED).bg(BG_TOPBAR),
        ));
    }
    right_spans.push(Span::styled(
        format!("{} ", format_bytes(total_bytes)),
        Style::default()
            .fg(size_color(total_bytes))
            .bg(BG_TOPBAR)
            .add_modifier(Modifier::BOLD),
    ));
    right_spans.push(Span::styled(
        format!("· {} ", state.group_mode.label()),
        Style::default().fg(TEXT_SECONDARY).bg(BG_TOPBAR),
    ));
    right_spans.push(Span::styled(
        format!("· Sort:{} ", state.sort_mode.label()),
        Style::default().fg(TEXT_SECONDARY).bg(BG_TOPBAR),
    ));

    let left_w: usize = spans.iter().map(|s| s.content.as_ref().width()).sum();
    let right_w: usize = right_spans.iter().map(|s| s.content.as_ref().width()).sum();
    let pad = (area.width as usize).saturating_sub(left_w + right_w);
    if pad > 0 {
        spans.push(Span::styled(
            " ".repeat(pad),
            Style::default().bg(BG_TOPBAR),
        ));
    }
    if left_w + right_w <= area.width as usize {
        spans.extend(right_spans);
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(BG_TOPBAR)),
        area,
    );
}

fn render_search_bar(frame: &mut ratatui::Frame<'_>, area: Rect, state: &AppState) {
    let border_color = if state.deep_grep_mode {
        HEAT_AMBER
    } else if state.cwd_only {
        ACCENT_LIVE
    } else {
        BORDER_ACTIVE
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let prompt = if state.deep_grep_mode {
        Span::styled(
            " ⌕ GREP ❯ ",
            Style::default().fg(HEAT_AMBER).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " ❯ ",
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )
    };

    let visible_chats = state.filtered_root_count;
    let total_tab_chats = state
        .display_all
        .iter()
        .filter(|e| !e.session.is_agent)
        .count();

    let mut badges = Vec::new();
    if state.cwd_only {
        let folder = crate::formatting::project_name(&state.cwd_path);
        badges.push(Span::styled(
            format!(" ● CWD:{folder} "),
            Style::default()
                .fg(Color::Rgb(15, 23, 42))
                .bg(ACCENT_LIVE)
                .add_modifier(Modifier::BOLD),
        ));
        badges.push(Span::raw(" "));
    }
    if !state.marked.is_empty() {
        badges.push(Span::styled(
            format!(" ✓ {} marked ", state.marked.len()),
            Style::default()
                .fg(Color::Rgb(15, 23, 42))
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ));
        badges.push(Span::raw(" "));
    }
    let count_color = if visible_chats == 0 && !state.query.is_empty() {
        HEAT_AMBER
    } else {
        TEXT_SECONDARY
    };
    let count_label = if visible_chats == total_tab_chats {
        format!(" {total_tab_chats} chats ")
    } else {
        format!(" {visible_chats}/{total_tab_chats} ")
    };
    badges.push(Span::styled(
        count_label,
        Style::default().fg(count_color).bg(BG_PILL),
    ));

    let badge_w: usize = badges.iter().map(|s| s.content.as_ref().width()).sum();
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(10),
            Constraint::Length((badge_w as u16).min(inner.width / 2)),
        ])
        .split(inner);

    let mut left_spans = vec![prompt];
    if state.query.is_empty() {
        let hint = if state.deep_grep_mode {
            "search inside full conversation transcripts across providers…"
        } else {
            "search chats, projects, branches, models… (in:term grep · p:agy · is:pinned · ^W cwd)"
        };
        let prompt_w: usize = left_spans.iter().map(|s| s.content.as_ref().width()).sum();
        let hint_budget = (cols[0].width as usize).saturating_sub(prompt_w + 3);
        left_spans.push(Span::styled("▏", Style::default().fg(ACCENT_CYAN)));
        left_spans.push(Span::styled(
            truncate_display_width(hint, hint_budget),
            Style::default().fg(TEXT_MUTED),
        ));
    } else {
        left_spans.push(Span::styled(
            state.query.clone(),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ));
        left_spans.push(Span::styled("█", Style::default().fg(ACCENT_CYAN)));
    }

    frame.render_widget(Paragraph::new(Line::from(left_spans)), cols[0]);
    frame.render_widget(
        Paragraph::new(Line::from(badges)).alignment(Alignment::Right),
        cols[1],
    );
}

fn checkout_lines(change: &crate::git::CheckoutChange, width: usize) -> Vec<Line<'_>> {
    let heading = if width < change.title.len() + 3 {
        "Git changed"
    } else {
        change.title
    };
    let title = Span::styled(
        format!(" ⚠ {heading} "),
        Style::default().fg(HEAT_AMBER).add_modifier(Modifier::BOLD),
    );
    let label = Style::default().fg(TEXT_SECONDARY);
    let value = Style::default().fg(TEXT_PRIMARY);
    let mut details = Line::from(vec![
        Span::styled(" Saved ", label),
        Span::styled(change.saved.as_str(), value),
    ]);
    if let Some(current) = &change.current {
        details.spans.push(Span::styled("  →  Current ", label));
        details.spans.push(Span::styled(current.as_str(), value));
    }
    if title.width() + details.width() <= width {
        let mut line = Line::from(title);
        line.spans.extend(details.spans);
        return vec![line];
    }
    if details.width() <= width {
        return vec![Line::from(title), details];
    }

    let budget = width.saturating_sub(9);
    let mut saved = truncate_display_width(&change.saved, budget);
    let mut current = change
        .current
        .as_deref()
        .map(|name| truncate_display_width(name, budget));
    // Keep the part that differs when both long names share the same prefix.
    if current.as_ref() == Some(&saved)
        && let Some(name) = &change.current
    {
        let common = change
            .saved
            .chars()
            .zip(name.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let suffix = |s: &str| {
            truncate_display_width(
                &format!("…{}", s.chars().skip(common).collect::<String>()),
                budget,
            )
        };
        saved = suffix(&change.saved);
        current = Some(suffix(name));
    }
    let row =
        |key, name: String| Line::from(vec![Span::styled(key, label), Span::styled(name, value)]);
    let mut lines = vec![Line::from(title), row(" Saved   ", saved)];
    if let Some(name) = current {
        lines.push(row(" Current ", name));
    }
    lines
}

fn render_main_split(frame: &mut ratatui::Frame<'_>, area: Rect, state: &mut AppState) {
    // Keep the warning visible even without the preview pane or while scrolling it.
    let mut area = area;
    if let Some(change) = state
        .resolve_resume_target()
        .and_then(|s| s.checkout_change.as_ref())
    {
        let lines = checkout_lines(change, area.width as usize);
        let height = (lines.len() as u16).min(area.height.saturating_sub(3));
        area.height -= height;
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(BG_PIN_GROUP)),
            Rect::new(area.x, area.bottom(), area.width, height),
        );
    }
    let show_preview = area.width >= 90;
    if show_preview {
        let panes = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
            .split(area);
        state.list_area = panes[0];
        state.preview_area = panes[1];
        render_session_list(frame, panes[0], state);
        render_preview_pane(frame, panes[1], state);
    } else {
        state.list_area = area;
        state.preview_area = Rect::default();
        render_session_list(frame, area, state);
    }
}

fn render_session_list(frame: &mut ratatui::Frame<'_>, area: Rect, state: &mut AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_MUTED));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if state.rows.is_empty() {
        let empty_lines = vec![
            Line::raw(""),
            Line::from(Span::styled(
                "  No matching sessions",
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::raw(""),
            Line::from(Span::styled(
                if !state.query.is_empty() || state.cwd_only || state.deep_grep_mode {
                    "  Press Esc to clear filters, or Shift-Tab to switch providers."
                } else {
                    "  Start a chat in Codex, Claude, OpenCode, or Antigravity CLI, or press Ctrl-N."
                },
                Style::default().fg(TEXT_MUTED),
            )),
        ];
        frame.render_widget(Paragraph::new(empty_lines), inner);
        return;
    }

    let viewport = inner.height as usize;
    if viewport == 0 {
        return;
    }
    if state.cursor < state.list_scroll {
        state.list_scroll = state.cursor;
    } else if state.cursor >= state.list_scroll + viewport {
        state.list_scroll = state.cursor + 1 - viewport;
    }

    let show_provider_pill = state.active_tab == ProviderTab::All;
    let width = inner.width as usize;
    let mut lines = Vec::with_capacity(viewport);

    for (offset, row) in state
        .rows
        .iter()
        .skip(state.list_scroll)
        .take(viewport)
        .enumerate()
    {
        let idx = state.list_scroll + offset;
        let is_selected = idx == state.cursor;
        lines.push(format_list_row(
            row,
            is_selected,
            show_provider_pill,
            state.group_mode == GroupMode::Timeline,
            &state.marked,
            width,
        ));
    }

    frame.render_widget(Paragraph::new(lines), inner);

    if state.rows.len() > viewport {
        let mut sb = ScrollbarState::new(state.rows.len()).position(state.cursor);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_symbol("┃")
                .track_symbol(Some("│"))
                .thumb_style(Style::default().fg(ACCENT_CYAN))
                .track_style(Style::default().fg(Color::Rgb(30, 41, 59))),
            area.inner(ratatui::layout::Margin {
                vertical: 1,
                horizontal: 0,
            }),
            &mut sb,
        );
    }
}

fn format_list_row(
    row: &ListRow,
    is_selected: bool,
    show_provider_pill: bool,
    timeline_mode: bool,
    marked: &BTreeSet<(ProviderKind, String)>,
    width: usize,
) -> Line<'static> {
    let base_bg = if is_selected {
        BG_SELECTED
    } else {
        Color::Reset
    };

    match row {
        ListRow::PinnedHeader { count } => {
            let text = format!(" ★ PINNED ({count})");
            let pad = width.saturating_sub(text.width());
            Line::from(vec![
                Span::styled(
                    text,
                    Style::default()
                        .fg(ACCENT_GOLD)
                        .bg(BG_PIN_GROUP)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" ".repeat(pad), Style::default().bg(BG_PIN_GROUP)),
            ])
        }
        ListRow::WorkspaceHeader {
            label,
            branch,
            project_path,
            chat_count,
            agent_count,
            total_bytes,
            size_is_estimate,
            is_security_scan,
            collapsed,
            missing,
            ..
        } => {
            let bg = if is_selected { BG_SELECTED } else { BG_GROUP };
            let marker = if is_selected { "▌" } else { " " };
            let chevron = if *collapsed { "▸" } else { "▾" };
            let count_str = if *agent_count > 0 {
                format!("{chat_count}c·{agent_count}a")
            } else {
                format!("{chat_count}c")
            };
            let size_str = format!(
                "{}{} ",
                if *size_is_estimate { "~" } else { "" },
                format_bytes(*total_bytes)
            );
            let short_path = shorten_home_path(project_path);

            let mut spans = vec![
                Span::styled(
                    marker,
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{chevron} "),
                    Style::default()
                        .fg(if *is_security_scan {
                            HEAT_AMBER
                        } else {
                            ACCENT_CYAN
                        })
                        .bg(bg),
                ),
                Span::styled(
                    truncate_display_width(label, 28),
                    Style::default()
                        .fg(if *is_security_scan {
                            HEAT_AMBER
                        } else {
                            TEXT_PRIMARY
                        })
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if !branch.is_empty() {
                spans.push(Span::styled(
                    format!(" @{}", truncate_display_width(branch, 18)),
                    Style::default().fg(ACCENT_SKY).bg(bg),
                ));
            }
            spans.push(Span::styled(
                format!(" ({count_str})"),
                Style::default().fg(TEXT_SECONDARY).bg(bg),
            ));
            if *missing && !*is_security_scan {
                spans.push(Span::styled(" ⚠", Style::default().fg(HEAT_CORAL).bg(bg)));
            }

            let left_used: usize = spans.iter().map(|s| s.content.as_ref().width()).sum();
            let right_used = size_str.width();
            let avail_for_path = width.saturating_sub(left_used + right_used + 3);
            if avail_for_path >= 10 && !short_path.is_empty() {
                let p = truncate_display_width(&short_path, avail_for_path);
                spans.push(Span::styled(
                    format!("  {p}"),
                    Style::default().fg(TEXT_MUTED).bg(bg),
                ));
            }
            let total_used: usize = spans.iter().map(|s| s.content.as_ref().width()).sum();
            let pad = width.saturating_sub(total_used + right_used);
            if pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
            }
            spans.push(Span::styled(
                size_str,
                Style::default()
                    .fg(size_color(*total_bytes))
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
            Line::from(spans)
        }
        ListRow::SessionRow {
            entry,
            agent_count,
            expanded,
            in_pinned_section,
            ..
        } => {
            let s = &entry.session;
            let is_marked = marked.contains(&(s.provider, s.session_id.clone()));
            let marker = if is_marked {
                Span::styled(
                    "✓",
                    Style::default()
                        .fg(ACCENT_LIVE)
                        .bg(base_bg)
                        .add_modifier(Modifier::BOLD),
                )
            } else if is_selected {
                Span::styled(
                    "▌",
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .bg(base_bg)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(" ", Style::default().bg(base_bg))
            };

            let num = if entry.display_number > 0 {
                format!("{:>3} ", entry.display_number)
            } else {
                "    ".to_string()
            };
            let mut spans = vec![
                marker,
                Span::styled(num, Style::default().fg(TEXT_MUTED).bg(base_bg)),
            ];

            if show_provider_pill {
                let (fg, bg) = provider_colors(s.provider);
                spans.push(Span::styled(
                    format!(" {} ", s.provider.short_code()),
                    Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(" ", Style::default().bg(base_bg)));
            }

            // Status glyphs (supports live + pinned simultaneously).
            if s.pinned && s.is_active {
                spans.push(Span::styled(
                    "★",
                    Style::default().fg(ACCENT_GOLD).bg(base_bg),
                ));
                spans.push(Span::styled(
                    "● ",
                    Style::default()
                        .fg(ACCENT_LIVE)
                        .bg(base_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if s.is_active {
                spans.push(Span::styled(
                    "●  ",
                    Style::default()
                        .fg(ACCENT_LIVE)
                        .bg(base_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if s.pinned {
                spans.push(Span::styled(
                    "★  ",
                    Style::default().fg(ACCENT_GOLD).bg(base_bg),
                ));
            } else if !s.project_exists {
                spans.push(Span::styled(
                    "⚠  ",
                    Style::default().fg(HEAT_CORAL).bg(base_bg),
                ));
            } else {
                spans.push(Span::styled("   ", Style::default().bg(base_bg)));
            }

            let compact_age = format_compact_age(s.last_updated);
            spans.push(Span::styled(
                format!("{compact_age:>6} "),
                Style::default().fg(age_color(s.last_updated)).bg(base_bg),
            ));

            let size_label = format!(
                "{}{}",
                if s.storage_size_is_estimate { "~" } else { "" },
                format_bytes(s.storage_bytes)
            );
            spans.push(Span::styled(
                format!("{size_label:>8} "),
                Style::default().fg(size_color(s.storage_bytes)).bg(base_bg),
            ));

            if *agent_count > 0 && !*in_pinned_section {
                let arrow = if *expanded { "▾" } else { "▸" };
                spans.push(Span::styled(
                    format!("{arrow}{agent_count}a "),
                    Style::default().fg(ACCENT_VIOLET).bg(base_bg),
                ));
            }

            if timeline_mode || *in_pinned_section {
                let repo = if !s.repo_name.is_empty() {
                    &s.repo_name
                } else {
                    &s.project_name
                };
                spans.push(Span::styled(
                    format!("{} ", truncate_display_width(repo, 16)),
                    Style::default().fg(ACCENT_SKY).bg(base_bg),
                ));
            }

            let used: usize = spans.iter().map(|sp| sp.content.as_ref().width()).sum();
            let title_budget = width.saturating_sub(used + 1);
            let title_text = truncate_display_width(&s.display_title, title_budget);
            let title_style = if is_selected {
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .bg(base_bg)
                    .add_modifier(Modifier::BOLD)
            } else if !s.alias.is_empty() {
                Style::default().fg(Color::Rgb(224, 242, 254)).bg(base_bg)
            } else {
                Style::default().fg(TEXT_PRIMARY).bg(base_bg)
            };
            spans.push(Span::styled(title_text, title_style));

            let total_used: usize = spans.iter().map(|sp| sp.content.as_ref().width()).sum();
            if is_selected && total_used < width {
                spans.push(Span::styled(
                    " ".repeat(width - total_used),
                    Style::default().bg(base_bg),
                ));
            }
            Line::from(spans)
        }
        ListRow::AgentRow {
            entry,
            is_last_sibling,
            is_orphan,
        } => {
            let s = &entry.session;
            let is_marked = marked.contains(&(s.provider, s.session_id.clone()));
            let marker = if is_marked {
                Span::styled("✓", Style::default().fg(ACCENT_LIVE).bg(base_bg))
            } else if is_selected {
                Span::styled("▌", Style::default().fg(ACCENT_VIOLET).bg(base_bg))
            } else {
                Span::styled(" ", Style::default().bg(base_bg))
            };
            let indent = "  ".repeat(s.agent_depth.saturating_sub(1).min(4));
            let branch = if *is_last_sibling { "└─" } else { "├─" };
            let age = format_compact_age(s.last_updated);
            let size = format_bytes(s.storage_bytes);
            let identity = if !s.agent_nickname.trim().is_empty() {
                s.agent_nickname.trim().to_string()
            } else if !s.agent_path.trim().is_empty() {
                s.agent_path
                    .trim_start_matches("/root/")
                    .trim_start_matches('/')
                    .to_string()
            } else {
                s.display_title.clone()
            };
            let label = if *is_orphan {
                format!("[orphan] Agent: {identity}")
            } else {
                format!("Agent: {identity}")
            };

            let mut spans = vec![
                marker,
                Span::styled(
                    format!("    {indent}{branch} "),
                    Style::default().fg(BORDER_MUTED).bg(base_bg),
                ),
                Span::styled(
                    format!("{age:>5} "),
                    Style::default().fg(TEXT_MUTED).bg(base_bg),
                ),
                Span::styled(
                    format!("{size:>8} "),
                    Style::default().fg(size_color(s.storage_bytes)).bg(base_bg),
                ),
            ];
            let used: usize = spans.iter().map(|sp| sp.content.as_ref().width()).sum();
            let budget = width.saturating_sub(used + 1);
            spans.push(Span::styled(
                truncate_display_width(&label, budget),
                Style::default()
                    .fg(if is_selected {
                        TEXT_PRIMARY
                    } else {
                        TEXT_SECONDARY
                    })
                    .bg(base_bg),
            ));
            let total_used: usize = spans.iter().map(|sp| sp.content.as_ref().width()).sum();
            if is_selected && total_used < width {
                spans.push(Span::styled(
                    " ".repeat(width - total_used),
                    Style::default().bg(base_bg),
                ));
            }
            Line::from(spans)
        }
    }
}

fn render_preview_pane(frame: &mut ratatui::Frame<'_>, area: Rect, state: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .padding(Padding::horizontal(1))
        .border_style(Style::default().fg(BORDER_MUTED))
        .title(Span::styled(
            " Preview ",
            Style::default()
                .fg(TEXT_SECONDARY)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(row) = state.selected_row() else {
        return;
    };

    let lines = match row {
        ListRow::PinnedHeader { .. } => Vec::new(),
        ListRow::WorkspaceHeader {
            label,
            branch,
            project_path,
            chat_count,
            agent_count,
            total_bytes,
            size_is_estimate,
            missing,
            providers,
            member_keys,
            ..
        } => build_workspace_preview_lines(
            state,
            label,
            branch,
            project_path,
            *chat_count,
            *agent_count,
            *total_bytes,
            *size_is_estimate,
            *missing,
            providers,
            member_keys,
            inner.width as usize,
        ),
        ListRow::SessionRow { entry, .. } | ListRow::AgentRow { entry, .. } => {
            build_session_preview_lines(state, entry, inner.width as usize)
        }
    };

    let para = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((state.preview_scroll, 0));
    frame.render_widget(para, inner);
}

#[allow(clippy::too_many_arguments)]
fn build_workspace_preview_lines(
    state: &AppState,
    label: &str,
    branch: &str,
    project_path: &str,
    chat_count: usize,
    agent_count: usize,
    total_bytes: u64,
    size_is_estimate: bool,
    missing: bool,
    providers: &[ProviderKind],
    member_keys: &[(ProviderKind, String)],
    width: usize,
) -> Vec<Line<'static>> {
    let key_set: HashSet<&(ProviderKind, String)> = member_keys.iter().collect();
    let members: Vec<&DisplaySession> = state
        .display_all
        .iter()
        .filter(|e| key_set.contains(&(e.session.provider, e.session.session_id.clone())))
        .collect();
    let chat_bytes: u64 = members
        .iter()
        .filter(|e| !e.session.is_agent)
        .map(|e| e.session.storage_bytes)
        .sum();
    let agent_bytes = total_bytes.saturating_sub(chat_bytes);

    let mut lines = vec![Line::from(vec![
        Span::styled(
            label.to_string(),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        if !branch.is_empty() {
            Span::styled(format!("  @{branch}"), Style::default().fg(ACCENT_SKY))
        } else {
            Span::raw("")
        },
    ])];

    // Provider pills strip.
    let mut pill_spans = Vec::new();
    for prov in providers {
        let (fg, bg) = provider_colors(*prov);
        let cnt = members
            .iter()
            .filter(|e| !e.session.is_agent && e.session.provider == *prov)
            .count();
        pill_spans.push(Span::styled(
            format!(" {} {cnt} ", prov.short_code()),
            Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
        ));
        pill_spans.push(Span::raw(" "));
    }
    if missing {
        pill_spans.push(Span::styled(
            " ⚠ Path missing ",
            Style::default()
                .fg(Color::Rgb(15, 23, 42))
                .bg(HEAT_CORAL)
                .add_modifier(Modifier::BOLD),
        ));
    }
    lines.push(Line::from(pill_spans));
    lines.push(Line::raw(""));

    lines.push(kv_line(
        "Path",
        shorten_home_path(project_path),
        TEXT_SECONDARY,
    ));
    lines.push(kv_line(
        "Volume",
        format!(
            "{}{}  ({} · {})",
            if size_is_estimate { "~" } else { "" },
            format_bytes(total_bytes),
            format_count(chat_count, "chat"),
            format_count(agent_count, "agent")
        ),
        size_color(total_bytes),
    ));

    if total_bytes > 0 && agent_bytes > 0 {
        lines.push(storage_bar_line(
            chat_bytes,
            agent_bytes,
            width.saturating_sub(4).min(34),
        ));
    }

    if let Some(latest) = members
        .iter()
        .map(|e| &e.session)
        .max_by_key(|s| s.last_updated)
    {
        lines.push(kv_line(
            "Latest",
            format!("{} ({})", latest.last_updated_age, latest.last_updated_text),
            age_color(latest.last_updated),
        ));
    }

    lines.push(Line::raw(""));
    lines.push(section_rule("Recent Conversations", width));

    let mut recent: Vec<&DisplaySession> = members
        .into_iter()
        .filter(|e| !e.session.is_agent)
        .collect();
    recent.sort_by(|a, b| b.session.last_updated.cmp(&a.session.last_updated));
    for entry in recent.into_iter().take(8) {
        let s = &entry.session;
        let age = format_compact_age(s.last_updated);
        let sz = format_bytes(s.storage_bytes);
        let (pfg, _) = provider_colors(s.provider);
        let budget = width.saturating_sub(24);
        lines.push(Line::from(vec![
            Span::styled(
                format!("{:>4} ", age),
                Style::default().fg(age_color(s.last_updated)),
            ),
            Span::styled(
                format!("{} ", s.provider.short_code()),
                Style::default().fg(pfg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:>7} ", sz),
                Style::default().fg(size_color(s.storage_bytes)),
            ),
            Span::styled(
                truncate_display_width(&s.display_title, budget),
                Style::default().fg(TEXT_PRIMARY),
            ),
        ]));
    }
    lines
}

fn build_session_preview_lines(
    state: &AppState,
    entry: &DisplaySession,
    width: usize,
) -> Vec<Line<'static>> {
    let s = &entry.session;
    let tx = state
        .transcript_cache
        .get(&(s.provider, s.session_id.clone()));
    let model = tx
        .filter(|t| !t.model.is_empty())
        .map(|t| t.model.as_str())
        .filter(|m| !m.is_empty())
        .unwrap_or(s.model.as_str());
    let turn_count = tx.map(|t| t.turn_count).unwrap_or(s.turn_count);

    let related_agents: Vec<&DisplaySession> = state
        .display_all
        .iter()
        .filter(|e| {
            e.session.provider == s.provider
                && e.session.is_agent
                && e.session.root_session_id == s.root_session_id
        })
        .collect();
    let agent_bytes: u64 = related_agents.iter().map(|e| e.session.storage_bytes).sum();

    let mut lines = vec![Line::from(Span::styled(
        s.display_title.clone(),
        Style::default()
            .fg(TEXT_PRIMARY)
            .add_modifier(Modifier::BOLD),
    ))];

    // Badges row.
    let (pfg, pbg) = provider_colors(s.provider);
    let mut badges = vec![
        Span::styled(
            format!(" {} ", s.provider.short_label()),
            Style::default()
                .fg(pfg)
                .bg(pbg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    if s.is_active {
        badges.push(Span::styled(
            " ● LIVE ",
            Style::default()
                .fg(Color::Rgb(15, 23, 42))
                .bg(ACCENT_LIVE)
                .add_modifier(Modifier::BOLD),
        ));
        badges.push(Span::raw(" "));
    }
    if s.pinned {
        badges.push(Span::styled(
            " ★ Pinned ",
            Style::default()
                .fg(Color::Rgb(15, 23, 42))
                .bg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        ));
        badges.push(Span::raw(" "));
    }
    if !model.is_empty() {
        badges.push(Span::styled(
            format!(" {model} "),
            Style::default().fg(ACCENT_SKY).bg(BG_PILL),
        ));
        badges.push(Span::raw(" "));
    }
    if turn_count > 0 {
        let noun = if s.provider == ProviderKind::Antigravity {
            "steps"
        } else {
            "turns"
        };
        badges.push(Span::styled(
            format!(" {turn_count} {noun} "),
            Style::default().fg(TEXT_SECONDARY).bg(BG_PILL),
        ));
    }
    lines.push(Line::from(badges));
    lines.push(Line::raw(""));

    // Compact metadata block.
    if s.is_agent {
        if !s.agent_nickname.is_empty() {
            lines.push(kv_line("Agent", s.agent_nickname.clone(), ACCENT_VIOLET));
        }
        if !s.agent_path.is_empty() {
            lines.push(kv_line("Subpath", s.agent_path.clone(), TEXT_SECONDARY));
        }
        lines.push(kv_line("Depth", s.agent_depth.to_string(), TEXT_MUTED));
    }

    let path_str = shorten_home_path(&s.project_path);
    if s.project_exists {
        lines.push(kv_line("Path", path_str, TEXT_SECONDARY));
    } else {
        lines.push(Line::from(vec![
            Span::styled("Path     ", Style::default().fg(TEXT_MUTED)),
            Span::styled(path_str, Style::default().fg(TEXT_MUTED)),
            Span::styled(
                "  ⚠ missing",
                Style::default().fg(HEAT_CORAL).add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    if !s.branch_display.is_empty() {
        lines.push(kv_line(
            "Branch",
            format!("@{}", s.branch_display),
            ACCENT_SKY,
        ));
    }
    let size_text = if !s.is_agent && !related_agents.is_empty() {
        format!(
            "{}  (+ {} across {} = {} total)",
            format_bytes(s.storage_bytes),
            format_bytes(agent_bytes),
            format_count(related_agents.len(), "agent"),
            format_bytes(s.storage_bytes.saturating_add(agent_bytes))
        )
    } else {
        format!(
            "{}{}",
            if s.storage_size_is_estimate { "~" } else { "" },
            format_bytes(s.storage_bytes)
        )
    };
    lines.push(kv_line(
        "Size",
        size_text,
        size_color(s.storage_bytes + agent_bytes),
    ));
    if !s.is_agent && !related_agents.is_empty() && s.storage_bytes + agent_bytes > 0 {
        lines.push(storage_bar_line(
            s.storage_bytes,
            agent_bytes,
            width.saturating_sub(4).min(34),
        ));
    }
    lines.push(kv_line(
        "Updated",
        format!("{} · {}", s.last_updated_age, s.last_updated_text),
        age_color(s.last_updated),
    ));
    if s.provider != ProviderKind::Antigravity {
        lines.push(kv_line("Started", s.timestamp_text.clone(), TEXT_MUTED));
    }
    lines.push(kv_line("ID", s.session_id.clone(), TEXT_MUTED));

    // Deep grep match callout if active.
    if let Some(snippet) = state.deep_matches.get(&(s.provider, s.session_id.clone())) {
        lines.push(Line::raw(""));
        lines.push(section_rule("Transcript Match", width));
        lines.push(Line::from(Span::styled(
            format!("“{snippet}”"),
            Style::default().fg(HEAT_AMBER),
        )));
    }

    // Recent conversation turns with crisp vertical speaker rail!
    lines.push(Line::raw(""));
    lines.push(section_rule("Recent Conversation", width));
    if let Some(tx) = tx
        && !tx.turns.is_empty()
    {
        let text_width = width.saturating_sub(3).max(16);
        for turn in &tx.turns {
            let (tag, color, rail_color) = match turn.role {
                TurnRole::User => ("▸ You", ACCENT_CYAN, Color::Rgb(34, 98, 122)),
                TurnRole::Assistant => ("▸ Assistant", ACCENT_LIVE, Color::Rgb(30, 96, 64)),
            };
            lines.push(Line::from(Span::styled(
                tag,
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )));
            for wrapped in wrap_plain_text(&turn.text, text_width, 5) {
                lines.push(Line::from(vec![
                    Span::styled("│ ", Style::default().fg(rail_color)),
                    Span::styled(
                        wrapped,
                        Style::default().fg(if turn.role == TurnRole::User {
                            TEXT_PRIMARY
                        } else {
                            Color::Rgb(203, 213, 225)
                        }),
                    ),
                ]));
            }
            lines.push(Line::raw(""));
        }
    } else if !s.preview.is_empty() {
        lines.push(Line::from(Span::styled(
            "▸ Prompt",
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )));
        for wrapped in wrap_plain_text(&s.preview, width.saturating_sub(3).max(16), 6) {
            lines.push(Line::from(vec![
                Span::styled("│ ", Style::default().fg(Color::Rgb(34, 98, 122))),
                Span::styled(wrapped, Style::default().fg(TEXT_PRIMARY)),
            ]));
        }
    } else {
        lines.push(Line::from(Span::styled(
            "  <no transcript preview available>",
            Style::default().fg(TEXT_MUTED),
        )));
    }

    // Subagents summary when hovering a root chat with agents.
    if !s.is_agent && !related_agents.is_empty() {
        lines.push(section_rule(
            &format!("Subagents ({})", related_agents.len()),
            width,
        ));
        let mut sorted_agents = related_agents;
        sorted_agents.sort_by(|a, b| b.session.storage_bytes.cmp(&a.session.storage_bytes));
        for a in sorted_agents.iter().take(5) {
            let name = if !a.session.agent_nickname.is_empty() {
                a.session.agent_nickname.as_str()
            } else {
                "agent"
            };
            lines.push(Line::from(vec![
                Span::styled("  · ", Style::default().fg(ACCENT_VIOLET)),
                Span::styled(
                    format!("{:>7} ", format_bytes(a.session.storage_bytes)),
                    Style::default().fg(size_color(a.session.storage_bytes)),
                ),
                Span::styled(
                    truncate_display_width(name, width.saturating_sub(16)),
                    Style::default().fg(TEXT_SECONDARY),
                ),
            ]));
        }
        if sorted_agents.len() > 5 {
            lines.push(Line::from(Span::styled(
                format!(
                    "  … +{} more (press → or Ctrl-A to expand tree)",
                    sorted_agents.len() - 5
                ),
                Style::default().fg(TEXT_MUTED),
            )));
        }
    }

    lines
}

fn wrap_plain_text(text: &str, max_width: usize, max_lines: usize) -> Vec<String> {
    let mut out = Vec::new();
    let width = max_width.max(12);
    for para in text.lines() {
        let trimmed = para.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut current = String::new();
        for word in trimmed.split_whitespace() {
            let word_w = word.width();
            if current.is_empty() {
                if word_w > width {
                    current = truncate_display_width(word, width);
                } else {
                    current.push_str(word);
                }
            } else if current.width() + 1 + word_w <= width {
                current.push(' ');
                current.push_str(word);
            } else {
                out.push(current);
                if out.len() >= max_lines {
                    if let Some(last) = out.last_mut() {
                        *last = truncate_display_width(last, width.saturating_sub(1)) + "…";
                    }
                    return out;
                }
                current = if word_w > width {
                    truncate_display_width(word, width)
                } else {
                    word.to_string()
                };
            }
        }
        if !current.is_empty() {
            out.push(current);
            if out.len() >= max_lines {
                return out;
            }
        }
    }
    out
}

fn kv_line(key: &str, value: String, value_color: Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{key:<8} "), Style::default().fg(TEXT_MUTED)),
        Span::styled(value, Style::default().fg(value_color)),
    ])
}

fn section_rule(title: &str, width: usize) -> Line<'static> {
    let prefix = format!("─ {title} ");
    let rem = width.saturating_sub(prefix.chars().count());
    Line::from(vec![
        Span::styled(
            prefix,
            Style::default()
                .fg(TEXT_SECONDARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("─".repeat(rem), Style::default().fg(BORDER_MUTED)),
    ])
}

fn storage_bar_line(chat_bytes: u64, agent_bytes: u64, bar_width: usize) -> Line<'static> {
    let total = chat_bytes.saturating_add(agent_bytes).max(1);
    let w = bar_width.max(8);
    let chat_cells = ((chat_bytes as f64 / total as f64) * w as f64).round() as usize;
    let chat_cells = chat_cells.clamp(usize::from(chat_bytes > 0), w);
    let agent_cells = w.saturating_sub(chat_cells);
    Line::from(vec![
        Span::styled("         ", Style::default()),
        Span::styled("█".repeat(chat_cells), Style::default().fg(ACCENT_CYAN)),
        Span::styled("▓".repeat(agent_cells), Style::default().fg(ACCENT_VIOLET)),
        Span::styled("  chat/agents", Style::default().fg(TEXT_MUTED)),
    ])
}

fn render_footer(frame: &mut ratatui::Frame<'_>, area: Rect, state: &AppState) {
    if let Some(toast) = &state.toast {
        let bg = if toast.is_error {
            BG_TOAST_ERR
        } else {
            BG_TOAST
        };
        let fg = if toast.is_error {
            HEAT_CORAL
        } else {
            ACCENT_LIVE
        };
        let pad = (area.width as usize).saturating_sub(toast.text.width() + 2);
        let line = Line::from(vec![
            Span::styled(
                format!(" {} ", toast.text),
                Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ".repeat(pad), Style::default().bg(bg)),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }

    let items: &[(&str, &str)] = &[
        ("↵", "Open"),
        ("→", "Agents"),
        ("⇧⇥", "AI"),
        ("^F", "Grep"),
        ("^B", "Pin"),
        ("^S", "Sort"),
        ("^G", "View"),
        ("^W", "CWD"),
        ("^N", "New"),
        ("^E", "Rename"),
        ("^Y", "Copy"),
        ("^X", "Handoff"),
        ("^K", "Clean"),
        ("^D", "Del"),
        ("F1", "Help"),
    ];

    let mut spans = vec![Span::styled(" ", Style::default().bg(BG_TOPBAR))];
    let mut used = 1usize;
    let budget = area.width as usize;
    for (key, desc) in items {
        let piece_w = key.width() + desc.width() + 3;
        if used + piece_w > budget {
            break;
        }
        spans.push(Span::styled(
            (*key).to_string(),
            Style::default()
                .fg(ACCENT_CYAN)
                .bg(BG_TOPBAR)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {desc}  "),
            Style::default().fg(TEXT_SECONDARY).bg(BG_TOPBAR),
        ));
        used += piece_w;
    }
    if used < budget {
        spans.push(Span::styled(
            " ".repeat(budget - used),
            Style::default().bg(BG_TOPBAR),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let w = (area.width * percent_x / 100)
        .clamp(44.min(area.width), area.width.saturating_sub(4).max(20));
    let h = height.min(area.height.saturating_sub(2).max(5));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn render_modal(frame: &mut ratatui::Frame<'_>, area: Rect, modal: &Modal) {
    match modal {
        Modal::Rename {
            original_title,
            input,
            ..
        } => {
            let rect = centered_rect(56, 10, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .padding(Padding::new(2, 2, 1, 0))
                .border_style(Style::default().fg(BORDER_ACTIVE))
                .style(Style::default().bg(BG_MODAL))
                .title(Span::styled(
                    " Rename Conversation ",
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            let lines = vec![
                Line::from(Span::styled(
                    format!("Current: {}", compress_text(original_title, 58)),
                    Style::default().fg(TEXT_MUTED),
                )),
                Line::raw(""),
                Line::from(vec![
                    Span::styled(
                        "❯ ",
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        input.clone(),
                        Style::default()
                            .fg(TEXT_PRIMARY)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("█", Style::default().fg(ACCENT_CYAN)),
                ]),
                Line::raw(""),
                Line::from(Span::styled(
                    "Enter save · Blank resets alias · Ctrl-U clear · Esc cancel",
                    Style::default().fg(TEXT_MUTED),
                )),
            ];
            frame.render_widget(
                Paragraph::new(lines)
                    .style(Style::default().bg(BG_MODAL))
                    .wrap(Wrap { trim: false }),
                inner,
            );
        }
        Modal::ConfirmDelete { targets } => {
            let rect = centered_rect(62, 15, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .padding(Padding::new(2, 2, 1, 0))
                .border_style(Style::default().fg(BORDER_WARN))
                .style(Style::default().bg(BG_MODAL))
                .title(Span::styled(
                    " Confirm Local History Deletion ",
                    Style::default().fg(HEAT_CORAL).add_modifier(Modifier::BOLD),
                ));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            let chats = targets.iter().filter(|s| !s.is_agent).count();
            let agents = targets.len() - chats;
            let bytes: u64 = targets.iter().map(|s| s.storage_bytes).sum();
            let has_recovery = targets
                .iter()
                .any(|s| matches!(s.provider, ProviderKind::Claude | ProviderKind::Antigravity));
            let mut lines = vec![
                Line::from(Span::styled(
                    format!(
                        "Remove {} and {} ({})?",
                        format_count(chats, "chat"),
                        format_count(agents, "agent"),
                        format_bytes(bytes)
                    ),
                    Style::default()
                        .fg(TEXT_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::raw(""),
            ];
            for t in targets.iter().take(4) {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {} ", t.provider.short_code()),
                        Style::default().fg(provider_colors(t.provider).0),
                    ),
                    Span::styled(
                        compress_text(&t.display_title, 48),
                        Style::default().fg(TEXT_SECONDARY),
                    ),
                ]));
            }
            if targets.len() > 4 {
                lines.push(Line::from(Span::styled(
                    format!("  … +{} more items", targets.len() - 4),
                    Style::default().fg(TEXT_MUTED),
                )));
            }
            lines.push(Line::raw(""));
            if has_recovery {
                lines.push(Line::from(Span::styled(
                    "Local CLI history only — Claude/Antigravity keeps a compressed recovery backup.",
                    Style::default().fg(ACCENT_SKY),
                )));
            } else {
                lines.push(Line::from(Span::styled(
                    "Local CLI history only — project files are never modified.",
                    Style::default().fg(TEXT_MUTED),
                )));
            }
            lines.push(Line::from(Span::styled(
                "[y / Enter] Delete   ·   [n / Esc] Cancel",
                Style::default().fg(HEAT_CORAL).add_modifier(Modifier::BOLD),
            )));
            frame.render_widget(
                Paragraph::new(lines)
                    .style(Style::default().bg(BG_MODAL))
                    .wrap(Wrap { trim: false }),
                inner,
            );
        }
        Modal::NewChat {
            project_path,
            workspace_label,
            selected_idx,
        } => {
            let rect = centered_rect(58, 13, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .padding(Padding::new(2, 2, 1, 0))
                .border_style(Style::default().fg(BORDER_ACTIVE))
                .style(Style::default().bg(BG_MODAL))
                .title(Span::styled(
                    " Start New AI Chat in Workspace ",
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            let order = [
                ProviderKind::Antigravity,
                ProviderKind::Codex,
                ProviderKind::Claude,
                ProviderKind::Opencode,
            ];
            let mut lines = vec![
                Line::from(vec![
                    Span::styled(
                        workspace_label.clone(),
                        Style::default()
                            .fg(TEXT_PRIMARY)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("  {}", shorten_home_path(project_path)),
                        Style::default().fg(TEXT_MUTED),
                    ),
                ]),
                Line::raw(""),
            ];
            for (idx, prov) in order.iter().enumerate() {
                let avail = which::which(prov.binary_name()).is_ok();
                let is_sel = idx == *selected_idx;
                let bg = if is_sel { BG_SELECTED } else { BG_MODAL };
                let (fg, _) = provider_colors(*prov);
                lines.push(Line::from(vec![
                    Span::styled(
                        if is_sel { " ▌ " } else { "   " },
                        Style::default().fg(ACCENT_CYAN).bg(bg),
                    ),
                    Span::styled(
                        format!("[{}] ", idx + 1),
                        Style::default().fg(TEXT_MUTED).bg(bg),
                    ),
                    Span::styled(
                        format!("{:<16}", prov.display_name()),
                        Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("({:<8})  ", prov.binary_name()),
                        Style::default().fg(TEXT_SECONDARY).bg(bg),
                    ),
                    Span::styled(
                        if avail { "ready" } else { "not in PATH" },
                        Style::default()
                            .fg(if avail { ACCENT_LIVE } else { TEXT_MUTED })
                            .bg(bg),
                    ),
                ]));
            }
            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "1-4 or Enter launch · Esc cancel",
                Style::default().fg(TEXT_MUTED),
            )));
            frame.render_widget(
                Paragraph::new(lines).style(Style::default().bg(BG_MODAL)),
                inner,
            );
        }
        Modal::Copy {
            session,
            selected_idx,
        } => {
            let rect = centered_rect(60, 13, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .padding(Padding::new(2, 2, 1, 0))
                .border_style(Style::default().fg(BORDER_ACTIVE))
                .style(Style::default().bg(BG_MODAL))
                .title(Span::styled(
                    " Quick Copy ",
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            let opts = [
                ("1", "Resume command", "cd <dir> && <cli> ..."),
                ("2", "Session ID", session.session_id.as_str()),
                ("3", "Workspace path", session.project_path.as_str()),
                ("4", "Last assistant reply", "latest AI response text"),
                ("5", "Cross-AI handoff Markdown", "context + recent turns"),
            ];
            let mut lines = vec![Line::raw("")];
            for (idx, (k, title, desc)) in opts.iter().enumerate() {
                let is_sel = idx == *selected_idx;
                let bg = if is_sel { BG_SELECTED } else { BG_MODAL };
                lines.push(Line::from(vec![
                    Span::styled(
                        if is_sel { " ▌ " } else { "   " },
                        Style::default().fg(ACCENT_CYAN).bg(bg),
                    ),
                    Span::styled(format!("[{k}] "), Style::default().fg(ACCENT_CYAN).bg(bg)),
                    Span::styled(
                        format!("{title:<26}"),
                        Style::default()
                            .fg(TEXT_PRIMARY)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        compress_text(desc, 24),
                        Style::default().fg(TEXT_MUTED).bg(bg),
                    ),
                ]));
            }
            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "1-5 or Enter copy · Esc cancel",
                Style::default().fg(TEXT_MUTED),
            )));
            frame.render_widget(
                Paragraph::new(lines).style(Style::default().bg(BG_MODAL)),
                inner,
            );
        }
        Modal::Handoff {
            markdown, scroll, ..
        } => {
            let rect = centered_rect(76, 23, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .padding(Padding::new(2, 2, 1, 0))
                .border_style(Style::default().fg(ACCENT_VIOLET))
                .style(Style::default().bg(BG_MODAL))
                .title(Span::styled(
                    " Cross-AI Handoff Packet ",
                    Style::default()
                        .fg(ACCENT_VIOLET)
                        .add_modifier(Modifier::BOLD),
                ));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(2)])
                .split(inner);

            let body = Paragraph::new(markdown.clone())
                .style(Style::default().fg(TEXT_PRIMARY).bg(BG_MODAL))
                .wrap(Wrap { trim: false })
                .scroll((*scroll, 0));
            frame.render_widget(body, parts[0]);

            let actions = vec![
                Line::from(Span::styled(
                    "─".repeat(parts[1].width as usize),
                    Style::default().fg(BORDER_MUTED),
                )),
                Line::from(vec![
                    Span::styled(
                        " [c/↵] ",
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("Copy MD  ", Style::default().fg(TEXT_PRIMARY)),
                    Span::styled(
                        "[s] ",
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("Save /tmp  ", Style::default().fg(TEXT_PRIMARY)),
                    Span::styled(
                        "[1] ",
                        Style::default()
                            .fg(ACCENT_VIOLET)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("→AGY  ", Style::default().fg(TEXT_SECONDARY)),
                    Span::styled(
                        "[2] ",
                        Style::default()
                            .fg(ACCENT_LIVE)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("→CDX  ", Style::default().fg(TEXT_SECONDARY)),
                    Span::styled(
                        "[3] ",
                        Style::default().fg(HEAT_AMBER).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("→CLD  ", Style::default().fg(TEXT_SECONDARY)),
                    Span::styled(
                        "[4] ",
                        Style::default().fg(ACCENT_SKY).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("→OPC  ", Style::default().fg(TEXT_SECONDARY)),
                    Span::styled("Esc close", Style::default().fg(TEXT_MUTED)),
                ]),
            ];
            frame.render_widget(
                Paragraph::new(actions).style(Style::default().bg(BG_MODAL)),
                parts[1],
            );
        }
        Modal::Cleanup {
            groups,
            marked,
            cursor,
            include_chats,
            confirm_input,
            recovery_bytes,
            recovery_count,
        } => {
            let desired_h = (groups.len() as u16 + 9).clamp(11, 22);
            let rect = centered_rect(82, desired_h, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .padding(Padding::new(2, 2, 1, 0))
                .border_style(Style::default().fg(HEAT_AMBER))
                .style(Style::default().bg(BG_MODAL))
                .title(Span::styled(
                    " Storage Cleanup & Recovery Dashboard ",
                    Style::default().fg(HEAT_AMBER).add_modifier(Modifier::BOLD),
                ));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            let sections = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Min(3),
                    Constraint::Length(2),
                ])
                .split(inner);

            let selected_bytes: u64 = groups
                .iter()
                .filter(|(_, g)| marked.contains(&g.key))
                .map(|(_, g)| g.storage_bytes)
                .sum();
            let total_avail: u64 = groups.iter().map(|(_, g)| g.storage_bytes).sum();
            let now = Local::now();

            let header = vec![
                Line::from(vec![
                    Span::styled(
                        format!(
                            "Eligible: {} ({})   ",
                            format_bytes(total_avail),
                            format_count(groups.len(), "group")
                        ),
                        Style::default()
                            .fg(TEXT_PRIMARY)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            "Selected: {} ({})   ",
                            format_bytes(selected_bytes),
                            marked.len()
                        ),
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            "Old chats 90d: {}   ",
                            if *include_chats { "ON" } else { "OFF" }
                        ),
                        Style::default().fg(if *include_chats {
                            HEAT_AMBER
                        } else {
                            TEXT_MUTED
                        }),
                    ),
                    if *recovery_count > 0 {
                        Span::styled(
                            format!(
                                "Recovery backups: {} ({})",
                                format_bytes(*recovery_bytes),
                                recovery_count
                            ),
                            Style::default().fg(ACCENT_VIOLET),
                        )
                    } else {
                        Span::raw("")
                    },
                ]),
                Line::from(Span::styled(
                    "─".repeat(sections[0].width as usize),
                    Style::default().fg(BORDER_MUTED),
                )),
            ];
            frame.render_widget(
                Paragraph::new(header).style(Style::default().bg(BG_MODAL)),
                sections[0],
            );

            let mut rows_lines = Vec::new();
            if groups.is_empty() {
                rows_lines.push(Line::raw(""));
                rows_lines.push(Line::from(Span::styled(
                    "No eligible cleanup candidates right now! Press [c] to include old 90d+ chats.",
                    Style::default().fg(ACCENT_LIVE),
                )));
            } else {
                let max_vis = sections[1].height as usize;
                let row_w = sections[1].width as usize;
                let scroll_start = cursor.saturating_sub(max_vis.saturating_sub(1));
                for (i, (prov, g)) in groups.iter().enumerate().skip(scroll_start).take(max_vis) {
                    let is_sel = i == *cursor;
                    let is_mark = marked.contains(&g.key);
                    let bg = if is_sel { BG_SELECTED } else { BG_MODAL };
                    let (pfg, _) = provider_colors(*prov);
                    let mut spans = vec![
                        Span::styled(
                            if is_sel { "▌ " } else { "  " },
                            Style::default().fg(ACCENT_CYAN).bg(bg),
                        ),
                        Span::styled(
                            if is_mark { "[✓] " } else { "[ ] " },
                            Style::default()
                                .fg(if is_mark { ACCENT_LIVE } else { TEXT_MUTED })
                                .bg(bg),
                        ),
                        Span::styled(
                            format!("{} ", prov.short_code()),
                            Style::default().fg(pfg).bg(bg).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{:<13} ", g.kind.label()),
                            Style::default().fg(TEXT_SECONDARY).bg(bg),
                        ),
                        Span::styled(
                            format!("{:>8} ", format_bytes(g.storage_bytes)),
                            Style::default()
                                .fg(size_color(g.storage_bytes))
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{:>4}d ", g.age_days(now)),
                            Style::default().fg(TEXT_MUTED).bg(bg),
                        ),
                        Span::styled(
                            format!("{:>3}s ", g.session_ids.len()),
                            Style::default().fg(TEXT_MUTED).bg(bg),
                        ),
                    ];
                    let used: usize = spans.iter().map(|s| s.content.as_ref().width()).sum();
                    let title_text =
                        truncate_display_width(&g.title, row_w.saturating_sub(used + 1));
                    spans.push(Span::styled(
                        title_text,
                        Style::default().fg(TEXT_PRIMARY).bg(bg),
                    ));
                    let total_used: usize = spans.iter().map(|s| s.content.as_ref().width()).sum();
                    if total_used < row_w {
                        spans.push(Span::styled(
                            " ".repeat(row_w - total_used),
                            Style::default().bg(bg),
                        ));
                    }
                    rows_lines.push(Line::from(spans));
                }
            }
            frame.render_widget(
                Paragraph::new(rows_lines).style(Style::default().bg(BG_MODAL)),
                sections[1],
            );

            let footer_lines = vec![
                Line::from(Span::styled(
                    "─".repeat(sections[2].width as usize),
                    Style::default().fg(BORDER_MUTED),
                )),
                if let Some(buf) = confirm_input {
                    Line::from(vec![
                        Span::styled(
                            "Type DELETE to confirm removal: ",
                            Style::default().fg(HEAT_CORAL).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            buf.clone(),
                            Style::default()
                                .fg(TEXT_PRIMARY)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("█", Style::default().fg(HEAT_CORAL)),
                        Span::styled(
                            "   (Enter confirm · Esc back)",
                            Style::default().fg(TEXT_MUTED),
                        ),
                    ])
                } else {
                    Line::from(vec![
                        Span::styled(
                            "Space ",
                            Style::default()
                                .fg(ACCENT_CYAN)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("mark  ", Style::default().fg(TEXT_SECONDARY)),
                        Span::styled(
                            "a ",
                            Style::default()
                                .fg(ACCENT_CYAN)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("all  ", Style::default().fg(TEXT_SECONDARY)),
                        Span::styled(
                            "c ",
                            Style::default()
                                .fg(ACCENT_CYAN)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("toggle 90d+ chats  ", Style::default().fg(TEXT_SECONDARY)),
                        Span::styled(
                            "↵ ",
                            Style::default().fg(HEAT_AMBER).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("delete selected  ", Style::default().fg(TEXT_SECONDARY)),
                        Span::styled("Esc close", Style::default().fg(TEXT_MUTED)),
                    ])
                },
            ];
            frame.render_widget(
                Paragraph::new(footer_lines).style(Style::default().bg(BG_MODAL)),
                sections[2],
            );
        }
        Modal::Help => {
            let rect = centered_rect(74, 25, area);
            frame.render_widget(Clear, rect);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .padding(Padding::new(2, 2, 1, 0))
                .border_style(Style::default().fg(BORDER_GOLD))
                .style(Style::default().bg(BG_MODAL))
                .title(Span::styled(
                    " Agent Session Hub — Shortcuts & Search ",
                    Style::default()
                        .fg(ACCENT_GOLD)
                        .add_modifier(Modifier::BOLD),
                ));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);

            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(2)])
                .split(inner);

            let lines = vec![
                Line::from(Span::styled(
                    "Navigation & Views",
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                )),
                help_row(
                    "Enter / Dbl-Click",
                    "Resume selected chat (or latest chat in workspace)",
                ),
                help_row(
                    "↑ ↓ / Ctrl-J / Wheel",
                    "Move selection · Shift-↑/↓ or Alt-J/K scroll preview",
                ),
                help_row(
                    "→ / ← / Ctrl-A",
                    "Expand or collapse subagent tree / workspace",
                ),
                help_row(
                    "Shift-Tab / Ctrl-P",
                    "Switch AI provider tab (All · AGY · CDX · CLD · OPC)",
                ),
                help_row(
                    "Ctrl-G / Ctrl-S",
                    "Cycle Grouping (Workspace/Project/Timeline) & Sort",
                ),
                help_row(
                    "Ctrl-W / `agx .`",
                    "Toggle Current Working Directory filter",
                ),
                Line::raw(""),
                Line::from(Span::styled(
                    "Power Actions",
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                )),
                help_row(
                    "Ctrl-F / in:<term>",
                    "Deep Transcript Grep across full chat histories",
                ),
                help_row("Ctrl-B", "Pin / unpin ★ favorite conversation to the top"),
                help_row(
                    "Ctrl-N / Ctrl-O",
                    "Start New AI Chat in workspace / Open folder only",
                ),
                help_row(
                    "Ctrl-Y / Ctrl-X",
                    "Quick Copy menu / Cross-AI Handoff Markdown export",
                ),
                help_row(
                    "Ctrl-E / Ctrl-R",
                    "Rename chat with local alias / Reset alias",
                ),
                help_row(
                    "Tab / Ctrl-D / Ctrl-K",
                    "Mark multiple / Delete (safe) / Cleanup Dashboard",
                ),
                Line::raw(""),
                Line::from(Span::styled(
                    "Search Syntax (multi-word AND by default)",
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                )),
                help_row(
                    "atlas passkey",
                    "Matches title, preview, project, branch, model",
                ),
                help_row(
                    "p:agy r:orbit b:main",
                    "Filter by provider, repo, branch, title (t:), #num",
                ),
                help_row(
                    "is:pinned  is:live",
                    "Show only pinned ★ or live ● sessions",
                ),
            ];
            frame.render_widget(
                Paragraph::new(lines).style(Style::default().bg(BG_MODAL)),
                parts[0],
            );
            let close_bar = vec![
                Line::from(Span::styled(
                    "─".repeat(parts[1].width as usize),
                    Style::default().fg(BORDER_MUTED),
                )),
                Line::from(Span::styled(
                    "Press Esc, Enter, F1, or ? to close",
                    Style::default().fg(TEXT_MUTED),
                )),
            ];
            frame.render_widget(
                Paragraph::new(close_bar).style(Style::default().bg(BG_MODAL)),
                parts[1],
            );
        }
    }
}

fn help_row(keys: &str, desc: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("  {keys:<22}"),
            Style::default()
                .fg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(desc.to_string(), Style::default().fg(TEXT_PRIMARY)),
    ])
}
