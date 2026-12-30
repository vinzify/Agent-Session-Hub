use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn cli_command(root: &Path, args: &[&str]) -> Command {
    cli_at(
        root,
        Path::new(env!("CARGO_BIN_EXE_agent-session-hub")),
        args,
    )
}

fn cli_at(root: &Path, binary: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(binary);
    command
        .args(args)
        .env("CODEX_SESSION_HUB_SESSION_ROOT", root.join("sessions"))
        .env(
            "CODEX_SESSION_HUB_CLAUDE_SESSION_ROOT",
            root.join("sessions"),
        )
        .env(
            "CODEX_SESSION_HUB_ANTIGRAVITY_SESSION_ROOT",
            root.join("sessions"),
        )
        .env("AGENT_SESSION_HUB_NO_UPDATE_CHECK", "1")
        .env("CODEX_SESSION_HUB_CONFIG_ROOT", root.join("config"))
        .env("CODEX_SESSION_HUB_CACHE_ROOT", root.join("cache"))
        .env_remove("CODEX_SESSION_HUB_DISABLE_CACHE")
        .stdin(std::process::Stdio::null());
    command
}

fn cli(root: &Path, args: &[&str]) -> Output {
    cli_command(root, args).output().unwrap()
}

fn query(root: &Path) -> String {
    let output = cli(root, &["--provider", "codex", "__query"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn write_session(path: &Path, id: &str, project: &Path, title: &str) {
    let meta = json!({
        "type": "session_meta",
        "payload": { "id": id, "timestamp": "2026-01-01T10:00:00Z", "cwd": project }
    });
    let message = json!({
        "type": "event_msg", "payload": { "type": "user_message", "message": title }
    });
    fs::write(path, format!("{meta}\n{message}\n")).unwrap();
}

fn managed_install(
    root: &Path,
) -> (
    std::path::PathBuf,
    std::path::PathBuf,
    Vec<std::path::PathBuf>,
) {
    let install = root.join("managed install è");
    let bin = root.join("custom launchers è");
    fs::create_dir_all(install.join("bin")).unwrap();
    fs::create_dir(&bin).unwrap();
    let install = install.canonicalize().unwrap();
    let bin = bin.canonicalize().unwrap();
    let executable = install.join("bin").join(if cfg!(windows) {
        "agent-session-hub.exe"
    } else {
        "agent-session-hub"
    });
    let mut copies = vec![executable.clone()];
    if cfg!(windows) {
        copies.push(bin.join("agent-session-hub.exe"));
    } else {
        for name in ["csx", "clx", "opx", "sessionhub"] {
            copies.push(bin.join(name));
        }
    }
    for path in &copies {
        fs::copy(env!("CARGO_BIN_EXE_agent-session-hub"), path).unwrap();
    }
    if cfg!(windows) {
        for name in ["csx.cmd", "clx.cmd", "opx.cmd", "sessionhub.cmd"] {
            fs::write(bin.join(name), b"custom existing wrapper\r\n").unwrap();
        }
    }
    let record = json!({"format":1,"install_root":install,"bin_root":bin});
    fs::write(install.join("installation.json"), record.to_string()).unwrap();
    fs::write(
        bin.join(".agent-session-hub-install.json"),
        record.to_string(),
    )
    .unwrap();
    (executable, bin, copies)
}

#[test]
fn installed_commands_backfill_missing_shortcuts_without_installer_or_network() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (exe, bin, copies) = managed_install(root);
    let agx = bin.join(if cfg!(windows) { "agx.cmd" } else { "agx" });
    let profile = root.join("profile");
    fs::write(&profile, b"custom shell configuration stays untouched\n").unwrap();
    let query = cli_at(root, &exe, &["--provider", "codex", "__query"])
        .output()
        .unwrap();
    assert!(query.status.success());
    assert!(!agx.exists());
    let probe_dir = root.join("version probe");
    fs::create_dir(&probe_dir).unwrap();
    let probe = probe_dir.join(if cfg!(windows) {
        "candidate.exe"
    } else {
        "candidate"
    });
    fs::copy(&exe, &probe).unwrap();
    assert!(
        cli_at(root, &probe, &["--version"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !agx.exists(),
        "a downloaded version probe must not migrate an installation"
    );
    let output = cli_at(root, &exe, &["providers"])
        .env("PROFILE", &profile)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("Added missing Agent Session Hub shortcuts")
    );
    assert!(agx.is_file());
    if cfg!(windows) {
        assert!(
            fs::read_to_string(&agx)
                .unwrap()
                .contains("--provider antigravity")
        );
        assert_eq!(
            fs::read(bin.join("csx.cmd")).unwrap(),
            b"custom existing wrapper\r\n"
        );
    } else {
        assert_eq!(fs::read(&agx).unwrap(), fs::read(&exe).unwrap());
    }
    let again = cli_at(root, &exe, &["version"]).output().unwrap();
    assert!(again.status.success());
    assert!(again.stderr.is_empty());
    assert!(
        cli_at(root, &exe, &["__migrate-shortcuts"])
            .output()
            .unwrap()
            .status
            .success()
    );
    for copy in copies {
        assert_eq!(fs::read(copy).unwrap(), fs::read(&exe).unwrap());
    }
    assert_eq!(
        fs::read(profile).unwrap(),
        b"custom shell configuration stays untouched\n"
    );
    assert!(!root.join("config").exists());
    assert!(!root.join("cache/update-check.json").exists());
}

#[test]
fn shortcut_migration_never_overwrites_existing_commands() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (exe, bin, _) = managed_install(root);
    let agx = bin.join(if cfg!(windows) { "agx.cmd" } else { "agx" });
    fs::write(&agx, b"unrelated user command").unwrap();
    let output = cli_at(root, &exe, &["__migrate-shortcuts"])
        .output()
        .unwrap();
    assert_eq!(output.status.success(), cfg!(windows));
    assert_eq!(fs::read(&agx).unwrap(), b"unrelated user command");
    #[cfg(unix)]
    {
        fs::remove_file(&agx).unwrap();
        std::os::unix::fs::symlink(root.join("missing target"), &agx).unwrap();
        assert!(
            !cli_at(root, &exe, &["__migrate-shortcuts"])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(fs::symlink_metadata(&agx).unwrap().file_type().is_symlink());
    }
}

#[cfg(windows)]
#[test]
fn windows_update_helper_runs_new_binary_migration_and_rolls_back_hook_failure() {
    use sha2::{Digest, Sha256};
    for fail_hook in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (exe, bin, copies) = managed_install(root);
        let source = root.join("new.exe");
        fs::copy(&exe, &source).unwrap();
        for path in &copies {
            fs::write(path, b"old executable").unwrap();
        }
        let stage = tempfile::Builder::new()
            .prefix("agent-session-hub-update-")
            .tempdir()
            .unwrap();
        let files = copies.iter().map(|path| json!({"destination":path,"source":source,"sha256":format!("{:x}",Sha256::digest(b"old executable"))})).collect::<Vec<_>>();
        let migration = if fail_hook {
            bin.join("missing.exe")
        } else {
            exe.clone()
        };
        let plan = stage.path().join("plan.json");
        fs::write(
            &plan,
            json!({"files":files,"stage":stage.path(),"migration":migration}).to_string(),
        )
        .unwrap();
        let script = stage.path().join("apply.ps1");
        fs::write(&script, include_str!("../src/update-windows.ps1")).unwrap();
        let result = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(script)
            .arg("-PlanPath")
            .arg(plan)
            .arg("-AshParentId")
            .arg("2147483647")
            .output()
            .unwrap();
        assert_eq!(
            result.status.success(),
            !fail_hook,
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        for path in copies {
            assert_eq!(
                fs::read(path).unwrap(),
                if fail_hook {
                    b"old executable".to_vec()
                } else {
                    fs::read(&source).unwrap()
                }
            );
        }
        assert_eq!(bin.join("agx.cmd").exists(), !fail_hook);
    }
}

fn antigravity_fixture(root: &Path) -> rusqlite::Connection {
    let sessions = root.join("sessions");
    fs::create_dir_all(sessions.join("conversations")).unwrap();
    let project = root.join("Sicilia café project");
    fs::create_dir(&project).unwrap();
    let connection =
        rusqlite::Connection::open(sessions.join("conversation_summaries.db")).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE conversation_summaries (
        conversation_id TEXT PRIMARY KEY, title TEXT, preview TEXT,
        last_modified_time TEXT, workspace_uris TEXT)",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO conversation_summaries VALUES ('ag-chat', 'Antigravity release plan',
        'Review the new release together', '2026-11-07 10:43:48.388633693+00:00', ?1)",
            [json!([reqwest::Url::from_directory_path(&project)
                .unwrap()
                .as_str()])
            .to_string()],
        )
        .unwrap();
    let db = rusqlite::Connection::open(sessions.join("conversations/ag-chat.db")).unwrap();
    db.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_payload BLOB)")
        .unwrap();
    connection
}

fn history_action(root: &Path, args: &[&str]) -> Command {
    let mut command = cli_command(root, args);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Isolate the process probe from whatever coding apps the developer is
        // running. All destructive tests point only at this test's store.
        let bin = root.join("process-probe");
        fs::create_dir_all(&bin).unwrap();
        let ps = bin.join("ps");
        fs::write(&ps, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&ps, fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))
        .unwrap();
        command.env("PATH", path);
    }
    command
}

fn only_backup(root: &Path, provider: &str) -> String {
    let entries = fs::read_dir(root.join("config/recovery").join(provider))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), 1);
    entries[0].clone()
}

#[test]
fn antigravity_delete_and_restore_preserve_unrelated_rows_caches_aliases_and_projects() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let conn = antigravity_fixture(root);
    conn.execute_batch("ALTER TABLE conversation_summaries ADD COLUMN parent_conversation_id TEXT DEFAULT '';
        ALTER TABLE conversation_summaries ADD COLUMN nesting_depth INTEGER DEFAULT 0;
        ALTER TABLE conversation_summaries ADD COLUMN agent_name TEXT DEFAULT '';
        ALTER TABLE conversation_summaries ADD COLUMN not_fully_idle INTEGER DEFAULT 0;
        INSERT INTO conversation_summaries SELECT 'ag-child','Worker','Child preview',last_modified_time,workspace_uris,'ag-chat',1,'Worker',0 FROM conversation_summaries WHERE conversation_id='ag-chat';
        INSERT INTO conversation_summaries SELECT 'keep','Keep','Keep preview',last_modified_time,workspace_uris,'ag-chat',0,'',0 FROM conversation_summaries WHERE conversation_id='ag-chat';
        CREATE VIRTUAL TABLE conversations_fts USING fts5(conversation_id UNINDEXED,title,body);
        INSERT INTO conversations_fts VALUES('ag-chat','Root','Root transcript'),('ag-child','Child','Child transcript'),('keep','Keep','Keep transcript');
        CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT NOT NULL) WITHOUT ROWID;
        INSERT INTO conversation_parents VALUES('ag-chat',''),('ag-child','ag-chat'),('keep','ag-chat');").unwrap();
    for id in ["ag-child", "keep"] {
        let db = rusqlite::Connection::open(root.join(format!("sessions/conversations/{id}.db")))
            .unwrap();
        db.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_payload BLOB)")
            .unwrap();
    }
    let cache = root.join("sessions/cache");
    fs::create_dir(&cache).unwrap();
    fs::write(cache.join("conversation_metadata.json"),json!({"conversations":{"ag-chat":{"summary":{"ID":"ag-chat","Cloud":false}},"ag-child":{"summary":{"ID":"ag-child","Cloud":false}},"keep":{"summary":{"ID":"keep"}}}}).to_string()).unwrap();
    fs::write(
        cache.join("last_conversations.json"),
        json!({"/example/root":"ag-chat","/example/other":"keep"}).to_string(),
    )
    .unwrap();
    let project = root.join("Sicilia café project/keep.rs");
    fs::write(&project, "user project stays unchanged\n").unwrap();
    assert!(
        cli(
            root,
            &["antigravity", "rename", "ag-chat", "--name", "Release work"]
        )
        .status
        .success()
    );
    let original = fs::read(root.join("sessions/conversations/ag-chat.db")).unwrap();
    let preview = history_action(root, &["antigravity", "delete", "ag-chat", "--dry-run"])
        .output()
        .unwrap();
    assert!(preview.status.success());
    assert!(String::from_utf8_lossy(&preview.stdout).contains("ag-child"));
    // A depth-zero fork has a parent too, but is an independent chat and must
    // survive deletion of the conversation it was forked from.
    assert!(!String::from_utf8_lossy(&preview.stdout).contains("[would delete] keep"));
    let deleted = history_action(root, &["antigravity", "delete", "ag-chat", "--yes"])
        .output()
        .unwrap();
    assert!(
        deleted.status.success(),
        "{}",
        String::from_utf8_lossy(&deleted.stderr)
    );
    assert!(!root.join("sessions/conversations/ag-chat.db").exists());
    assert!(!root.join("sessions/conversations/ag-child.db").exists());
    assert!(root.join("sessions/conversations/keep.db").exists());
    assert_eq!(
        conn.query_row(
            "SELECT conversation_id FROM conversation_parents",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "keep"
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM conversation_summaries", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM conversations_fts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(cache.join("conversation_metadata.json")).unwrap())
            .unwrap();
    assert!(meta["conversations"].get("ag-chat").is_none());
    assert!(meta["conversations"].get("keep").is_some());
    let id = only_backup(root, "antigravity");
    // Another conversation/cache entry appears after deletion. Restore must not
    // replace the shared index/cache with an old whole-store snapshot.
    conn.execute(
        "UPDATE conversation_summaries SET title='Keep changed' WHERE conversation_id='keep'",
        [],
    )
    .unwrap();
    let mut meta = meta;
    meta["conversations"]["new unrelated entry"] = json!({"summary":{"ID":"new unrelated entry"}});
    fs::write(cache.join("conversation_metadata.json"), meta.to_string()).unwrap();
    let restored = history_action(root, &["antigravity", "recovery", "restore", &id])
        .output()
        .unwrap();
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    assert_eq!(
        fs::read(root.join("sessions/conversations/ag-chat.db")).unwrap(),
        original
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM conversation_parents", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM conversation_summaries", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM conversations_fts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        3
    );
    assert_eq!(
        conn.query_row(
            "SELECT title FROM conversation_summaries WHERE conversation_id='keep'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "Keep changed"
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(cache.join("conversation_metadata.json")).unwrap())
            .unwrap();
    assert!(meta["conversations"].get("new unrelated entry").is_some());
    assert!(
        String::from_utf8_lossy(&cli(root, &["antigravity", "__query"]).stdout)
            .contains("Release work")
    );
    assert_eq!(
        fs::read_to_string(project).unwrap(),
        "user project stays unchanged\n"
    );
    assert!(
        history_action(root, &["antigravity", "recovery", "restore", &id])
            .output()
            .unwrap()
            .status
            .success(),
        "restore is idempotent"
    );
    assert!(
        !cli(root, &["antigravity", "recovery", "purge", &id])
            .status
            .success()
    );
    assert!(
        cli(root, &["antigravity", "recovery", "purge", &id, "--yes"])
            .status
            .success()
    );
    assert!(!root.join("config/recovery/antigravity").join(id).exists());
}

#[test]
fn antigravity_deletion_fails_closed_on_active_busy_corrupt_or_unknown_stores() {
    for scenario in [
        "active",
        "busy",
        "corrupt cache",
        "unknown table",
        "unknown parent schema",
        "hidden parent index child",
        "bad workspace child",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let conn = antigravity_fixture(root);
        match scenario {
            "active"=>conn.execute_batch("ALTER TABLE conversation_summaries ADD COLUMN not_fully_idle INTEGER DEFAULT 1").unwrap(),
            "busy"=>conn.execute_batch("BEGIN IMMEDIATE").unwrap(),
            "corrupt cache"=>{fs::create_dir(root.join("sessions/cache")).unwrap();fs::write(root.join("sessions/cache/conversation_metadata.json"),b"{ damaged").unwrap();},
            "unknown table"=>conn.execute_batch("CREATE TABLE future_links (conversation_id TEXT)").unwrap(),
            "unknown parent schema"=>conn.execute_batch("CREATE TABLE conversation_parents (conversation_id TEXT, parent_id TEXT, future_relation TEXT)").unwrap(),
            "hidden parent index child"=>conn.execute_batch("CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT NOT NULL) WITHOUT ROWID; INSERT INTO conversation_parents VALUES('hidden-child','ag-chat')").unwrap(),
            "bad workspace child"=>conn.execute_batch("ALTER TABLE conversation_summaries ADD COLUMN parent_conversation_id TEXT DEFAULT ''; ALTER TABLE conversation_summaries ADD COLUMN nesting_depth INTEGER DEFAULT 0; INSERT INTO conversation_summaries SELECT 'hidden-child','Child','Preserve',last_modified_time,'','ag-chat',1 FROM conversation_summaries WHERE conversation_id='ag-chat'").unwrap(),
            _=>unreachable!(),
        }
        let path = root.join("sessions/conversations/ag-chat.db");
        let before = fs::read(&path).unwrap();
        let output = history_action(root, &["antigravity", "delete", "ag-chat", "--yes"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{scenario}");
        assert_eq!(fs::read(path).unwrap(), before);
        assert!(
            !root.join("config/recovery/antigravity").exists(),
            "{scenario}"
        );
    }
}

#[test]
fn antigravity_browser_keeps_valid_chats_when_an_incomplete_workspace_row_exists() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let conn = antigravity_fixture(root);
    for (id, value) in [("empty", Some("")), ("null", None), ("damaged", Some("{"))] {
        conn.execute("INSERT INTO conversation_summaries SELECT ?1,'Incomplete','Do not alter',last_modified_time,?2 FROM conversation_summaries WHERE conversation_id='ag-chat'", rusqlite::params![id, value]).unwrap();
        fs::copy(
            root.join("sessions/conversations/ag-chat.db"),
            root.join(format!("sessions/conversations/{id}.db")),
        )
        .unwrap();
    }
    let before = fs::read(root.join("sessions/conversation_summaries.db")).unwrap();
    let output = cli(root, &["antigravity", "__query"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = String::from_utf8(output.stdout).unwrap();
    assert!(rows.contains("ag-chat"));
    assert!(!rows.contains("Incomplete"));
    assert_eq!(
        fs::read(root.join("sessions/conversation_summaries.db")).unwrap(),
        before
    );
    for id in ["empty", "null", "damaged"] {
        assert!(
            root.join(format!("sessions/conversations/{id}.db"))
                .exists()
        );
    }
}

#[cfg(unix)]
#[test]
fn antigravity_wait_for_exit_reloads_history_and_refuses_new_descendants_without_signalling() {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };
    for new_child in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let conn = antigravity_fixture(root);
        let mut command = history_action(
            root,
            &[
                "antigravity",
                "delete",
                "ag-chat",
                "--yes",
                "--wait-for-exit",
            ],
        );
        fs::write(
            root.join("process-probe/ps"),
            format!(
                "#!/bin/sh\nif [ ! -e '{}' ]; then printf '123 S agy agy\\n'; fi\n",
                root.join("closed").display()
            ),
        )
        .unwrap();
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut error = BufReader::new(child.stderr.take().unwrap());
        let mut messages = String::new();
        loop {
            let mut line = String::new();
            assert!(error.read_line(&mut line).unwrap() > 0, "{messages}");
            messages.push_str(&line);
            if line.contains("Waiting up to 60 seconds") {
                break;
            }
        }
        if new_child {
            conn.execute_batch("ALTER TABLE conversation_summaries ADD COLUMN parent_conversation_id TEXT DEFAULT ''; ALTER TABLE conversation_summaries ADD COLUMN nesting_depth INTEGER DEFAULT 0; INSERT INTO conversation_summaries SELECT 'new-child','New child','Keep',last_modified_time,workspace_uris,'ag-chat',1 FROM conversation_summaries WHERE conversation_id='ag-chat'").unwrap();
            fs::copy(
                root.join("sessions/conversations/ag-chat.db"),
                root.join("sessions/conversations/new-child.db"),
            )
            .unwrap();
        } else {
            conn.execute_batch("UPDATE conversation_summaries SET last_modified_time='2026-12-06T12:00:00Z' WHERE conversation_id='ag-chat'").unwrap();
        }
        fs::write(root.join("closed"), b"fixture closed normally").unwrap();
        std::io::Read::read_to_string(&mut error, &mut messages).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.success(), !new_child, "{messages}");
        assert!(!messages.contains("SIGTERM"));
        if new_child {
            assert!(messages.contains("selection changed"));
            assert!(root.join("sessions/conversations/ag-chat.db").exists());
            assert!(root.join("sessions/conversations/new-child.db").exists());
            assert!(!root.join("config/recovery/antigravity").exists());
        } else {
            assert!(!root.join("sessions/conversations/ag-chat.db").exists());
            only_backup(root, "antigravity");
        }
    }
}

fn claude_fixture(root: &Path) {
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("keep.rs"), "keep user code").unwrap();
    for (relative, prompt) in [
        ("root-chat.jsonl", "Main project work"),
        ("root-chat/subagents/agent-audit.jsonl", "Audit work"),
        (
            "root-chat/subagents/workflows/run/agent-review.jsonl",
            "Review work",
        ),
    ] {
        let path = root.join("sessions/proj").join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path,format!("{}\n",json!({"sessionId":"root-chat","cwd":project,"timestamp":"2026-01-01T12:00:00Z","type":"user","message":{"content":prompt}}))).unwrap();
    }
    fs::write(
        root.join("sessions/proj/root-chat/subagents/workflows/run/agent-review.meta.json"),
        json!({"parentAgentId":"audit","toolUseId":"tool-1"}).to_string(),
    )
    .unwrap();
}

#[test]
fn claude_agent_grouping_sidecar_refresh_delete_and_recovery_work_together() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    claude_fixture(root);
    let collapsed = cli(root, &["claude", "__query"]);
    assert!(collapsed.status.success());
    assert!(!String::from_utf8_lossy(&collapsed.stdout).contains("S:claude:root-chat:agent:"));
    let review = "root-chat:agent:workflows/run/agent-review.jsonl";
    let preview = cli(
        root,
        &["claude", "__preview", &format!("S:claude:{review}")],
    );
    assert!(String::from_utf8_lossy(&preview.stdout).contains("Depth:    2"));
    fs::write(
        root.join("sessions/proj/root-chat/subagents/workflows/run/agent-review.meta.json"),
        json!({"parentAgentId":""}).to_string(),
    )
    .unwrap();
    let preview = cli(
        root,
        &["claude", "__preview", &format!("S:claude:{review}")],
    );
    assert!(String::from_utf8_lossy(&preview.stdout).contains("Depth:    1"));
    assert!(
        cli(
            root,
            &["claude", "rename", "root-chat", "--name", "Claude work"]
        )
        .status
        .success()
    );
    let plan = cli(root, &["claude", "cleanup", "--agents", "--dry-run"]);
    assert!(plan.status.success());
    assert!(String::from_utf8_lossy(&plan.stdout).contains("2 sessions"));
    let deleted = history_action(root, &["claude", "delete", "root-chat", "--yes"])
        .output()
        .unwrap();
    assert!(
        deleted.status.success(),
        "{}",
        String::from_utf8_lossy(&deleted.stderr)
    );
    assert!(!root.join("sessions/proj/root-chat.jsonl").exists());
    assert!(
        !root
            .join("sessions/proj/root-chat/subagents/agent-audit.jsonl")
            .exists()
    );
    let id = only_backup(root, "claude");
    let restored = history_action(root, &["claude", "recovery", "restore", &id])
        .output()
        .unwrap();
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    assert!(
        root.join("sessions/proj/root-chat/subagents/workflows/run/agent-review.meta.json")
            .exists()
    );
    assert!(
        String::from_utf8_lossy(&cli(root, &["claude", "__query"]).stdout).contains("Claude work")
    );
    assert_eq!(
        fs::read_to_string(root.join("project/keep.rs")).unwrap(),
        "keep user code"
    );
    fs::write(
        root.join("sessions/proj/root-chat.jsonl"),
        "newer user transcript",
    )
    .unwrap();
    assert!(
        !history_action(root, &["claude", "recovery", "restore", &id])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(root.join("sessions/proj/root-chat.jsonl")).unwrap(),
        "newer user transcript"
    );
}

#[cfg(unix)]
#[test]
fn active_producer_or_history_symlink_blocks_local_deletion() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let _conn = antigravity_fixture(root);
    let mut command = history_action(root, &["antigravity", "delete", "ag-chat", "--yes"]);
    let ps = root.join("process-probe/ps");
    fs::write(&ps, "#!/bin/sh\nprintf '123 S agy agy\\n'\n").unwrap();
    fs::set_permissions(ps, fs::Permissions::from_mode(0o755)).unwrap();
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Close Antigravity"));
    let path = root.join("sessions/conversations/ag-chat.db");
    fs::remove_file(&path).unwrap();
    let outside = root.join("project-file.db");
    fs::write(&outside, b"unrelated project file").unwrap();
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    assert!(
        !history_action(root, &["antigravity", "delete", "ag-chat", "--yes"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read(outside).unwrap(), b"unrelated project file");
}

#[cfg(target_os = "linux")]
mod antigravity_shutdown {
    use super::*;
    use std::{
        os::unix::process::CommandExt,
        process::{Child, Stdio},
        time::{Duration, Instant},
    };

    // A real native executable with inherited read-only conversation FDs. Never
    // run or signal the developer's agy, or query their real history in tests.
    struct FixtureProcess(Child);
    impl Drop for FixtureProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn spawn(root: &Path, selected: bool, also_other: bool, ignore_term: bool) -> FixtureProcess {
        spawn_fixture(root, selected, also_other, ignore_term, false)
    }

    fn spawn_fixture(
        root: &Path,
        selected: bool,
        also_other: bool,
        ignore_term: bool,
        flush: bool,
    ) -> FixtureProcess {
        let bin = root.join("process-probe");
        fs::create_dir_all(&bin).unwrap();
        let binary = bin.join("agy");
        if !binary.exists() {
            let source = bin.join("main.rs");
            fs::write(
                &source,
                r#"
use std::{io::Write, sync::atomic::{AtomicBool, Ordering}, time::Duration};
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn cancel(_: i32) {}
extern "C" fn stop(_: i32) { STOP.store(true, Ordering::SeqCst); }
unsafe extern "C" { fn signal(sig: i32, handler: usize) -> usize; }
fn main() {
    unsafe { signal(2, cancel as *const () as usize); }
    let flush = std::env::var_os("ASH_TEST_FLUSH_PATH");
    if flush.is_some() { unsafe { signal(15, stop as *const () as usize); } }
    if let Some(ready) = std::env::var_os("ASH_TEST_READY_PATH") { std::fs::write(ready, b"ready").unwrap(); }
    let stop_file = std::env::var_os("ASH_TEST_STOP_FILE");
    for _ in 0..6000 {
        if STOP.load(Ordering::SeqCst) { break; }
        if stop_file.as_ref().is_some_and(|p| std::path::Path::new(p).exists()) { return; }
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(path) = flush {
        // Simulate an opaque history flush before exit, changing the snapshot.
        std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(&[0; 4096]).unwrap();
    }
}
"#,
            )
            .unwrap();
            let output = Command::new("rustc")
                .arg(source)
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let mut command = Command::new(&binary);
        command.stderr(Stdio::null());
        let input = if selected { "ag-chat" } else { "keep" };
        let path = root.join(format!("sessions/conversations/{input}.db"));
        if flush {
            command.env("ASH_TEST_FLUSH_PATH", &path);
        }
        command.stdin(fs::File::open(&path).unwrap());
        if also_other {
            command.stdout(fs::File::open(root.join("sessions/conversations/keep.db")).unwrap());
        } else {
            command.stdout(Stdio::null());
        }
        if ignore_term {
            // SAFETY: only changes a signal disposition in this test child
            // before exec. No allocation, locks, or parent process mutation.
            unsafe {
                command.pre_exec(|| {
                    libc::signal(libc::SIGTERM, libc::SIG_IGN);
                    Ok(())
                });
            }
        }
        let mut child = FixtureProcess(command.spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(3);
        while fs::read_link(format!("/proc/{}/exe", child.0.id()))
            .ok()
            .as_ref()
            != Some(&binary.canonicalize().unwrap())
        {
            assert!(Instant::now() < deadline, "fixture did not exec");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "fixture exited early"
        );
        child
    }

    fn command(root: &Path, args: &[&str], pids: &[u32]) -> Command {
        let command = history_action(root, args);
        let pid_list = pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let ps = which::which("ps").unwrap();
        fs::write(
            root.join("process-probe/ps"),
            format!(
                "#!/bin/sh\n'{}' -p '{}' -o pid= -o stat= -o comm= -o args=\nexit 0\n",
                ps.display(),
                pid_list
            ),
        )
        .unwrap();
        command
    }

    fn fixture(root: &Path) -> rusqlite::Connection {
        let conn = antigravity_fixture(root);
        fs::copy(
            root.join("sessions/conversations/ag-chat.db"),
            root.join("sessions/conversations/keep.db"),
        )
        .unwrap();
        conn
    }

    #[test]
    fn explicit_close_stops_only_verified_process_then_deletes_and_recovers() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _conn = fixture(root);
        let before = fs::metadata(root.join("sessions/conversations/ag-chat.db"))
            .unwrap()
            .len();
        let mut child = spawn_fixture(root, true, false, false, true);
        let output = command(
            root,
            &[
                "antigravity",
                "delete",
                "ag-chat",
                "--yes",
                "--close-running",
            ],
            &[child.0.id()],
        )
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(child.0.try_wait().unwrap().is_some());
        assert!(!root.join("sessions/conversations/ag-chat.db").exists());
        assert!(root.join("sessions/conversations/keep.db").exists());
        let id = only_backup(root, "antigravity");
        let restored = history_action(root, &["antigravity", "recovery", "restore", &id])
            .output()
            .unwrap();
        assert!(
            restored.status.success(),
            "{}",
            String::from_utf8_lossy(&restored.stderr)
        );
        assert!(root.join("sessions/conversations/ag-chat.db").exists());
        assert_eq!(
            fs::metadata(root.join("sessions/conversations/ag-chat.db"))
                .unwrap()
                .len(),
            before + 4096
        );
    }

    #[test]
    fn terminal_sigint_keeps_hub_waiting_for_the_native_cli_and_exit_is_clean() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _conn = fixture(root);
        // Compile the isolated native stub, then release the standalone instance.
        drop(spawn(root, true, false, false));
        let ready = root.join("ready");
        let stop = root.join("stop");
        let path = std::env::join_paths(std::iter::once(root.join("process-probe")).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        let mut command = cli_command(root, &["antigravity", "--resume", "ag-chat"]);
        command
            .env("PATH", path)
            .env("ASH_TEST_READY_PATH", &ready)
            .env("ASH_TEST_STOP_FILE", &stop)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        struct Group(Child, std::path::PathBuf);
        impl Drop for Group {
            fn drop(&mut self) {
                // Ask the native fixture to exit even if an assertion fails;
                // only the directly owned Child is ever forcibly cleaned up.
                let _ = fs::write(&self.1, b"exit");
                std::thread::sleep(Duration::from_millis(30));
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut group = Group(command.spawn().unwrap(), stop.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "native fixture did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            unsafe { libc::kill(-(group.0.id() as i32), libc::SIGINT) },
            0
        );
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            group.0.try_wait().unwrap().is_none(),
            "hub must not abandon its still-running native child"
        );
        fs::write(stop, b"exit").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = group.0.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < deadline, "hub did not reap the native CLI");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn yes_alone_and_dry_run_never_stop_a_process() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _conn = fixture(root);
        let mut child = spawn(root, true, false, false);
        for dry_run in [false, true] {
            let args = if dry_run {
                vec![
                    "antigravity",
                    "delete",
                    "ag-chat",
                    "--dry-run",
                    "--close-running",
                ]
            } else {
                vec!["antigravity", "delete", "ag-chat", "--yes"]
            };
            let output = command(root, &args, &[child.0.id()]).output().unwrap();
            assert_eq!(
                output.status.success(),
                dry_run,
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(child.0.try_wait().unwrap().is_none());
            assert!(root.join("sessions/conversations/ag-chat.db").exists());
            assert!(!root.join("config/recovery/antigravity").exists());
        }
    }

    #[test]
    fn unrelated_or_shared_chat_refuses_before_stopping_any_process() {
        for shared in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let _conn = fixture(root);
            let mut selected = spawn(root, true, shared, false);
            let mut other = spawn(root, false, false, false);
            let output = command(
                root,
                &[
                    "antigravity",
                    "delete",
                    "ag-chat",
                    "--yes",
                    "--close-running",
                ],
                &[selected.0.id(), other.0.id()],
            )
            .output()
            .unwrap();
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr).contains("No processes stopped"));
            assert!(selected.0.try_wait().unwrap().is_none());
            assert!(other.0.try_wait().unwrap().is_none());
            assert!(root.join("sessions/conversations/ag-chat.db").exists());
            assert!(!root.join("config/recovery/antigravity").exists());
        }
    }

    #[test]
    fn missing_ownership_proof_or_wrong_executable_never_signals() {
        for wrong_exe in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let _conn = fixture(root);
            let mut child = spawn(root, true, false, false);
            let mut command = command(
                root,
                &[
                    "antigravity",
                    "delete",
                    "ag-chat",
                    "--yes",
                    "--close-running",
                ],
                &[child.0.id()],
            );
            if wrong_exe {
                // Make the installed native binary differ from the live one.
                fs::rename(
                    root.join("process-probe/agy"),
                    root.join("process-probe/old-agy"),
                )
                .unwrap();
                fs::copy(
                    which::which("true").unwrap(),
                    root.join("process-probe/agy"),
                )
                .unwrap();
            } else {
                // Selection is not held by this process, even though its name
                // and (potentially stale) launch arguments claim otherwise.
                fs::write(
                    root.join("process-probe/ps"),
                    format!(
                        "#!/bin/sh\nprintf '{} S agy agy --conversation ag-chat\\n'\n",
                        std::process::id()
                    ),
                )
                .unwrap();
                // /proc/self in the hub is not this test's PID, and the test's
                // executable must not be mistaken for agy or signalled.
            }
            let output = command.output().unwrap();
            assert!(!output.status.success());
            assert!(child.0.try_wait().unwrap().is_none());
            assert!(root.join("sessions/conversations/ag-chat.db").exists());
            assert!(!root.join("config/recovery/antigravity").exists());
        }
    }

    #[test]
    fn matching_executable_and_stale_resume_argument_without_open_database_is_not_proof() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _conn = fixture(root);
        drop(spawn(root, true, false, false));
        let mut child = FixtureProcess(
            Command::new(root.join("process-probe/agy"))
                .args(["--conversation", "ag-chat"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        std::thread::sleep(Duration::from_millis(30));
        let output = command(
            root,
            &[
                "antigravity",
                "delete",
                "ag-chat",
                "--yes",
                "--close-running",
            ],
            &[child.0.id()],
        )
        .output()
        .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("launch arguments are not proof"));
        assert!(child.0.try_wait().unwrap().is_none());
        assert!(root.join("sessions/conversations/ag-chat.db").exists());
        assert!(!root.join("config/recovery/antigravity").exists());
    }

    #[test]
    fn unresponsive_cli_is_not_force_killed_and_history_is_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _conn = fixture(root);
        let mut child = spawn(root, true, false, true);
        let output = command(
            root,
            &[
                "antigravity",
                "delete",
                "ag-chat",
                "--yes",
                "--close-running",
            ],
            &[child.0.id()],
        )
        .output()
        .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("will not force-kill"));
        assert!(child.0.try_wait().unwrap().is_none());
        assert!(root.join("sessions/conversations/ag-chat.db").exists());
        assert!(!root.join("config/recovery/antigravity").exists());
    }
}

#[test]
fn damaged_or_relocated_recovery_is_refused_without_partial_restore_and_can_be_purged() {
    for scenario in ["corrupt archive", "wrong root", "unsafe path"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        claude_fixture(root);
        let deleted = history_action(root, &["claude", "delete", "root-chat", "--yes"])
            .output()
            .unwrap();
        assert!(
            deleted.status.success(),
            "{}",
            String::from_utf8_lossy(&deleted.stderr)
        );
        let id = only_backup(root, "claude");
        let dir = root.join("config/recovery/claude").join(&id);
        match scenario {
            "corrupt archive" => fs::write(dir.join("history.tar.gz"), b"damaged backup").unwrap(),
            "wrong root" => {
                let other = root.join("other-store");
                fs::create_dir(&other).unwrap();
                let path = dir.join("manifest.json");
                let mut manifest: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                manifest["root"] = json!(other.canonicalize().unwrap());
                fs::write(path, manifest.to_string()).unwrap();
            }
            "unsafe path" => {
                let path = dir.join("manifest.json");
                let mut manifest: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                manifest["files"][0]["relative"] = json!("../project/keep.rs");
                fs::write(path, manifest.to_string()).unwrap();
            }
            _ => unreachable!(),
        }
        let restored = history_action(root, &["claude", "recovery", "restore", &id])
            .output()
            .unwrap();
        assert!(!restored.status.success(), "{scenario}");
        assert!(
            !root.join("sessions/proj/root-chat.jsonl").exists(),
            "{scenario}"
        );
        assert!(
            !root
                .join("sessions/proj/root-chat/subagents/agent-audit.jsonl")
                .exists(),
            "{scenario}"
        );
        assert_eq!(
            fs::read_to_string(root.join("project/keep.rs")).unwrap(),
            "keep user code"
        );
        assert!(dir.exists());
        // Even a damaged archive can be explicitly purged. An invalid manifest
        // is deliberately left untouched, since its scope cannot be validated.
        if scenario == "corrupt archive" {
            let purged = cli(root, &["claude", "recovery", "purge", &id, "--yes"]);
            assert!(purged.status.success());
            assert!(!dir.exists());
        }
    }
}

#[cfg(unix)]
#[test]
fn claude_chat_cleanup_requires_confirmation_and_keeps_a_recoverable_copy() {
    use std::{io::Write, os::unix::fs::PermissionsExt, process::Stdio};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    claude_fixture(root);
    for answer in ["cancel\n", "DELETE\n"] {
        let mut command = history_action(
            root,
            &["claude", "cleanup", "--chats", "--older-than", "0d"],
        );
        let fzf = root.join("process-probe/fzf");
        fs::write(&fzf, "#!/bin/sh\nif [ \"${1-}\" = \"--version\" ]; then printf '0.67.0\\n'; exit 0; fi\nIFS= read -r row\nprintf '%s\\n' \"$row\"\n").unwrap();
        fs::set_permissions(&fzf, fs::Permissions::from_mode(0o755)).unwrap();
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answer.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if answer == "cancel\n" {
            assert!(root.join("sessions/proj/root-chat.jsonl").exists());
            assert!(!root.join("config/recovery/claude").exists());
        }
    }
    assert!(!root.join("sessions/proj/root-chat.jsonl").exists());
    assert!(
        !root
            .join("sessions/proj/root-chat/subagents/agent-audit.jsonl")
            .exists()
    );
    let id = only_backup(root, "claude");
    assert!(
        history_action(root, &["claude", "recovery", "restore", &id])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(root.join("sessions/proj/root-chat.jsonl").exists());
    assert_eq!(
        fs::read_to_string(root.join("project/keep.rs")).unwrap(),
        "keep user code"
    );
}

#[test]
fn opencode_v2_query_preview_alias_and_alternate_root_safety_work_without_workspace_branch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("sessions")).unwrap();
    let path = root.join("sessions/opencode.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE workspace(id TEXT PRIMARY KEY,provider TEXT,binding TEXT,created_at INTEGER,last_used_at INTEGER);
        CREATE TABLE session_v2(id TEXT PRIMARY KEY,slug TEXT,directory TEXT,title TEXT,time_created INTEGER,time_updated INTEGER,time_archived INTEGER,parent_id TEXT,workspace_id TEXT);
        CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,seq INTEGER,data TEXT);
        CREATE TABLE session_part(session_id TEXT,data TEXT);
        CREATE TABLE session(id TEXT,slug TEXT,directory TEXT,title TEXT,time_created INTEGER,time_updated INTEGER,time_archived INTEGER);
        INSERT INTO session VALUES('op-v2','old','','STALE_LEGACY_CANARY',1,999999,NULL);
        INSERT INTO session_v2 VALUES('op-v2','new','',NULL,1,2,NULL,NULL,NULL);
        INSERT INTO session_message VALUES('msg','op-v2','user',1,'{\"text\":\"OPENCODE_V2_PREVIEW_CANARY\"}');").unwrap();
    let command = |args: &[&str]| {
        let mut command = cli_command(root, args);
        command.env(
            "CODEX_SESSION_HUB_OPENCODE_SESSION_ROOT",
            root.join("sessions"),
        );
        command
    };
    let before = fs::read(&path).unwrap();
    let query = command(&["opencode", "__query"]).output().unwrap();
    assert!(
        query.status.success(),
        "{}",
        String::from_utf8_lossy(&query.stderr)
    );
    let text = String::from_utf8(query.stdout).unwrap();
    assert!(text.contains("OPENCODE_V2_PREVIEW_CANARY"));
    assert!(!text.contains("STALE_LEGACY_CANARY"));
    let renamed = command(&["opencode", "rename", "op-v2", "--name", "My v2 chat"])
        .output()
        .unwrap();
    assert!(
        renamed.status.success(),
        "{}",
        String::from_utf8_lossy(&renamed.stderr)
    );
    let preview = command(&["opencode", "__preview", "S:opencode:op-v2"])
        .output()
        .unwrap();
    assert!(preview.status.success());
    assert!(String::from_utf8_lossy(&preview.stdout).contains("My v2 chat"));
    let deleted = command(&["opencode", "delete", "op-v2", "--yes"])
        .output()
        .unwrap();
    assert!(!deleted.status.success());
    assert!(
        String::from_utf8_lossy(&deleted.stderr)
            .contains("alternate hub session roots are browse-only")
    );
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn alternate_opencode_store_is_browse_only_and_native_delete_is_not_invoked() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("sessions")).unwrap();
    let path = root.join("sessions/opencode.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE session (id TEXT PRIMARY KEY, slug TEXT, directory TEXT, title TEXT, time_created INTEGER, time_updated INTEGER, time_archived INTEGER, workspace_id TEXT, parent_id TEXT);
        CREATE TABLE workspace (id TEXT, branch TEXT);
        CREATE TABLE message (id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
        CREATE TABLE part (id TEXT, message_id TEXT, time_created INTEGER, data TEXT);
        INSERT INTO session VALUES ('op-chat','chat','','Local history',1,1,NULL,NULL,NULL);").unwrap();
    let command = |args: &[&str]| {
        let mut command = cli_command(root, args);
        command.env(
            "CODEX_SESSION_HUB_OPENCODE_SESSION_ROOT",
            root.join("sessions"),
        );
        command
    };
    let query = command(&["opencode", "__query"]).output().unwrap();
    assert!(query.status.success());
    assert!(String::from_utf8_lossy(&query.stdout).contains("Local history"));
    let before = fs::read(&path).unwrap();
    let deleted = command(&["opencode", "delete", "op-chat", "--yes"])
        .output()
        .unwrap();
    assert!(!deleted.status.success());
    assert!(
        String::from_utf8_lossy(&deleted.stderr)
            .contains("alternate hub session roots are browse-only")
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    let cleanup = command(&["opencode", "cleanup", "--chats", "--dry-run"])
        .output()
        .unwrap();
    assert!(cleanup.status.success());
    assert!(String::from_utf8_lossy(&cleanup.stdout).contains("No cleanup candidates"));
}

#[test]
fn antigravity_recovery_preserves_committed_messages_in_wal_companions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let _index = antigravity_fixture(root);
    // Create a stable snapshot with an uncheckpointed committed WAL, then copy
    // all three files to an offline conversation store (no writer owns it).
    let source = rusqlite::Connection::open(root.join("source.db")).unwrap();
    source
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
        CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_payload BLOB);
        INSERT INTO steps VALUES (1,x'6c6174657374206d657373616765');",
        )
        .unwrap();
    for suffix in ["", "-wal", "-shm"] {
        fs::copy(
            root.join(format!("source.db{suffix}")),
            root.join(format!("sessions/conversations/ag-chat.db{suffix}")),
        )
        .unwrap();
    }
    let before = ["", "-wal", "-shm"].map(|suffix| {
        fs::read(root.join(format!("sessions/conversations/ag-chat.db{suffix}"))).unwrap()
    });
    let deleted = history_action(root, &["antigravity", "delete", "ag-chat", "--yes"])
        .output()
        .unwrap();
    assert!(
        deleted.status.success(),
        "{}",
        String::from_utf8_lossy(&deleted.stderr)
    );
    let id = only_backup(root, "antigravity");
    let restored = history_action(root, &["antigravity", "recovery", "restore", &id])
        .output()
        .unwrap();
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    for (index, suffix) in ["", "-wal", "-shm"].into_iter().enumerate() {
        assert_eq!(
            fs::read(root.join(format!("sessions/conversations/ag-chat.db{suffix}"))).unwrap(),
            before[index]
        );
    }
    let restored =
        rusqlite::Connection::open(root.join("sessions/conversations/ag-chat.db")).unwrap();
    assert_eq!(
        restored
            .query_row("SELECT step_payload FROM steps WHERE idx=1", [], |r| r
                .get::<_, Vec<u8>>(0))
            .unwrap(),
        b"latest message"
    );
}

#[test]
fn antigravity_queries_previews_and_aliases_leave_conversation_data_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let connection = antigravity_fixture(root);
    let index_path = root.join("sessions/conversation_summaries.db");
    let session_path = root.join("sessions/conversations/ag-chat.db");
    let index_before = fs::read(&index_path).unwrap();
    let session_before = fs::read(&session_path).unwrap();
    let output = cli(root, &["antigravity", "__query"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = String::from_utf8(output.stdout).unwrap();
    assert!(rows.contains("S:antigravity:ag-chat"));
    assert!(rows.contains("Antigravity release plan"));
    assert!(rows.contains("Sicilia café project"));
    let preview = cli(root, &["agx", "__preview", "S:antigravity:ag-chat"]);
    assert!(preview.status.success());
    let preview = String::from_utf8(preview.stdout).unwrap();
    assert!(preview.contains("Review the new release together"));
    assert!(preview.contains("Size:"));
    assert!(!preview.contains("Started:"));
    assert!(
        cli(
            root,
            &[
                "antigravity",
                "rename",
                "ag-chat",
                "--name",
                "AG local alias"
            ]
        )
        .status
        .success()
    );
    let output = cli(root, &["agx", "__query", "title:AG local alias"]);
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("AG local alias")
    );
    assert!(root.join("config/antigravity-index.json").is_file());
    assert!(
        cli(root, &["antigravity", "reset", "ag-chat"])
            .status
            .success()
    );
    assert!(
        String::from_utf8(cli(root, &["antigravity", "__query"]).stdout)
            .unwrap()
            .contains("Antigravity release plan")
    );
    assert!(
        !cli(root, &["antigravity", "delete", "ag-chat"])
            .status
            .success()
    );
    assert!(
        cli(root, &["antigravity", "cleanup", "--dry-run"])
            .status
            .success()
    );
    assert_eq!(fs::read(index_path).unwrap(), index_before);
    assert_eq!(fs::read(session_path).unwrap(), session_before);
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM conversation_summaries", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(!root.join("cache/update-check.json").exists());
}

#[test]
fn antigravity_launcher_identity_and_provider_diagnostics_are_correct() {
    let temp = tempfile::tempdir().unwrap();
    let launcher = temp
        .path()
        .join(if cfg!(windows) { "agx.exe" } else { "agx" });
    // This tests argv[0], not installed-copy migration (covered separately).
    // A symlink avoids executing a just-written inode while concurrent POSIX
    // test subprocesses may briefly inherit its writable descriptor.
    #[cfg(unix)]
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_agent-session-hub"), &launcher).unwrap();
    #[cfg(not(unix))]
    fs::copy(env!("CARGO_BIN_EXE_agent-session-hub"), &launcher).unwrap();
    let help = Command::new(&launcher).arg("help").output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("agx browse"));
    assert!(help.contains("agx delete"));
    assert!(help.contains("agx cleanup"));
    let doctor = cli(temp.path(), &["agx", "doctor"]);
    assert!(doctor.status.success());
    let doctor = String::from_utf8(doctor.stdout).unwrap();
    assert!(doctor.contains("Provider: antigravity"));
    assert!(doctor.contains("BinaryName: agy"));
    let providers = cli(temp.path(), &["providers"]);
    assert!(
        String::from_utf8(providers.stdout)
            .unwrap()
            .contains("agx => Antigravity CLI (antigravity)")
    );
}

#[test]
fn all_providers_resume_in_the_selected_workspace_and_fail_closed_when_missing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let original = root.join("original");
    let selected = root.join("Sicilia café #1 % [draft]");
    let bin = root.join("bin");
    for path in [&original, &selected, &bin] {
        fs::create_dir(path).unwrap();
    }
    let source = root.join("native.rs");
    fs::write(&source, r#"
fn main() {
    println!("NATIVE_CWD={}", std::env::current_dir().unwrap().display());
    println!("ENV_PWD={}", std::env::var("PWD").unwrap_or_default());
    for arg in std::env::args().skip(1) { println!("ARG={arg}"); }
    #[cfg(target_os = "linux")] {
        unsafe extern "C" { fn getppid() -> i32; }
        let parent = unsafe { getppid() };
        println!("HUB_CWD={}", std::fs::read_link(format!("/proc/{parent}/cwd")).unwrap().display());
    }
}
"#).unwrap();
    let fixture = root.join(if cfg!(windows) {
        "native.exe"
    } else {
        "native"
    });
    let compiled = Command::new("rustc")
        .arg(source)
        .arg("-o")
        .arg(&fixture)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    for native in ["codex", "claude", "opencode", "agy"] {
        let name = if cfg!(windows) {
            format!("{native}.exe")
        } else {
            native.to_string()
        };
        fs::copy(&fixture, bin.join(name)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let expected = selected.canonicalize().unwrap();
    for provider in ["codex", "claude", "opencode", "antigravity"] {
        for project in [
            selected.clone(),
            std::path::PathBuf::from("../Sicilia café #1 % [draft]"),
        ] {
            let output = cli_command(
                root,
                &[
                    provider,
                    "--resume",
                    "fixture-session",
                    "--project-path",
                    project.to_str().unwrap(),
                ],
            )
            .current_dir(&original)
            .env("PATH", &path)
            .output()
            .unwrap();
            assert!(
                output.status.success(),
                "{provider}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let stdout = String::from_utf8(output.stdout).unwrap();
            let native_cwd = stdout
                .lines()
                .find_map(|line| line.strip_prefix("NATIVE_CWD="))
                .unwrap();
            assert_eq!(Path::new(native_cwd).canonicalize().unwrap(), expected);
            assert!(
                stdout.contains(&format!("ENV_PWD={native_cwd}\n")),
                "{stdout}"
            );
            #[cfg(target_os = "linux")]
            assert!(
                stdout.contains(&format!("HUB_CWD={}\n", expected.display())),
                "{stdout}"
            );
            if provider == "codex" {
                assert!(
                    stdout.contains(&format!("ARG=--cd\nARG={native_cwd}\n")),
                    "{stdout}"
                );
            }
            assert!(!stdout.contains('\x1b'));
            assert!(
                !output.stderr.contains(&0x1b),
                "redirected streams must not receive terminal control bytes"
            );
        }
        let missing = root.join("missing-workspace");
        let output = cli_command(
            root,
            &[
                provider,
                "--resume",
                "fixture-session",
                "--project-path",
                missing.to_str().unwrap(),
            ],
        )
        .current_dir(&original)
        .env("PATH", &path)
        .output()
        .unwrap();
        assert!(!output.status.success());
        assert!(
            output.stdout.is_empty(),
            "native CLI must not start in the original folder"
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("Cannot open workspace"));
        // Previously installed shell functions cd first and pass only the ID.
        let legacy = cli_command(root, &[provider, "--resume", "fixture-session"])
            .current_dir(&selected)
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(legacy.status.success());
        let legacy_stdout = String::from_utf8(legacy.stdout).unwrap();
        let legacy_cwd = legacy_stdout
            .lines()
            .find_map(|line| line.strip_prefix("NATIVE_CWD="))
            .unwrap();
        assert_eq!(Path::new(legacy_cwd).canonicalize().unwrap(), expected);
    }
}

#[cfg(unix)]
#[test]
fn antigravity_browse_resumes_with_the_documented_arguments_and_workspace() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let _connection = antigravity_fixture(root);
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    for (name, content) in [
        (
            "fzf",
            "#!/bin/sh\nprintf '\\nenter\\nS:antigravity:ag-chat\\n'\n",
        ),
        (
            "agy",
            "#!/bin/sh\nprintf 'ARG1=%s\\nARG2=%s\\nCWD=%s\\n' \"$1\" \"$2\" \"$PWD\"\n",
        ),
    ] {
        let path = bin.join(name);
        fs::write(&path, content).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let output = cli_command(root, &["antigravity", "browse"])
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result = String::from_utf8(output.stdout).unwrap();
    assert!(result.contains("ARG1=--conversation\nARG2=ag-chat\n"));
    let cwd = result
        .lines()
        .find_map(|line| line.strip_prefix("CWD="))
        .unwrap();
    assert_eq!(
        Path::new(cwd).canonicalize().unwrap(),
        root.join("Sicilia café project").canonicalize().unwrap()
    );
    let invalid = cli_command(root, &["antigravity", "--resume", "--help"])
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
}

#[test]
fn corrupt_alias_index_blocks_mutations_without_touching_sessions_or_aliases() {
    for command in [
        vec!["rename", "chat", "--name", "New title"],
        vec!["reset", "chat"],
        vec!["delete", "chat"],
        vec!["cleanup", "--dry-run"],
        vec!["__query"],
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("sessions")).unwrap();
        fs::create_dir(root.join("config")).unwrap();
        let session = root.join("sessions/chat.jsonl");
        write_session(
            &session,
            "chat",
            &root.join("project"),
            "Keep this conversation",
        );
        let before = fs::read(&session).unwrap();
        let index = root.join("config/index.json");
        let damaged = b"{\"providers\": { damaged";
        fs::write(&index, damaged).unwrap();
        let mut args = vec!["--provider", "codex"];
        args.extend(command);
        let output = cli(root, &args);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("file left unchanged"));
        assert_eq!(fs::read(index).unwrap(), damaged);
        assert_eq!(fs::read(session).unwrap(), before);
    }
}

#[test]
fn update_management_commands_do_not_prompt_for_a_provider_or_launch_the_picker() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        vec!["version"],
        vec!["--version"],
        vec!["-V"],
        vec!["-v"],
        vec!["codex", "version"],
        vec!["codex", "-v"],
        vec!["clx", "-v"],
        vec!["opencode", "-v"],
        vec!["antigravity", "-v"],
        vec!["--provider", "claude", "-v"],
        vec!["--provider", "claude", "update", "--help"],
        vec!["check-update", "--help"],
    ] {
        let output = cli(temp.path(), &args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!String::from_utf8_lossy(&output.stderr).contains("Select CLI"));
        assert!(!output.stdout.is_empty());
    }
    let output = cli(temp.path(), &["-v", "unexpected"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("version accepts no arguments"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("Select CLI"));
    let output = cli(temp.path(), &["update", "--unexpected"]);
    assert!(!output.status.success());
    let output = cli(temp.path(), &["update", "--yes"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("not a recorded installer-managed installation")
    );
    assert!(!temp.path().join("cache/update-check.json").exists());
}

#[test]
fn cached_queries_follow_file_changes_aliases_new_sessions_and_deletions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let sessions = root.join("sessions");
    fs::create_dir(&sessions).unwrap();
    let first = sessions.join("first.jsonl");
    write_session(
        &first,
        "first",
        &root.join("project"),
        "Fix the account settings page",
    );

    let cold = query(root);
    assert_eq!(query(root), cold);
    assert!(root.join("cache/codex.json").exists());

    let rename = cli(
        root,
        &[
            "--provider",
            "codex",
            "rename",
            "first",
            "--name",
            "Account settings",
        ],
    );
    assert!(rename.status.success());
    assert!(query(root).contains("Account settings"));
    assert!(
        cli(root, &["--provider", "codex", "reset", "first"])
            .status
            .success()
    );
    write_session(
        &first,
        "first",
        &root.join("project"),
        "Implement multilingual settings and preferences",
    );
    let changed = query(root);
    assert!(changed.contains("Implement multilingual settings"));
    assert!(!changed.contains("Fix the account settings page"));

    // An incomplete log must become visible once its writer appends metadata.
    let second = sessions.join("second.jsonl");
    fs::write(&second, "{incomplete\n").unwrap();
    assert!(!query(root).contains("S:codex:second"));
    write_session(
        &second,
        "second",
        &root.join("other"),
        "Prepare the release checklist",
    );
    assert!(query(root).contains("S:codex:second"));
    fs::remove_file(&first).unwrap();
    assert!(!query(root).contains("S:codex:first"));
}

#[test]
fn preview_detects_replacement_at_the_same_git_path_and_recovers() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("review");
    let init = || {
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(&project)
                .status()
                .unwrap()
                .success()
        );
    };
    let preview = || {
        let out = cli(root, &["codex", "__preview", "S:codex:old"]);
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    init();
    fs::create_dir(root.join("sessions")).unwrap();
    write_session(&root.join("sessions/old.jsonl"), "old", &project, "Review");
    assert!(!preview().contains("Repository changed"));
    fs::rename(project.join(".git"), root.join("saved")).unwrap();
    init();
    // Some filesystems lack creation times. On Unix we also have the inode.
    if cfg!(unix)
        || fs::metadata(root.join("saved")).unwrap().created().ok()
            != fs::metadata(project.join(".git")).unwrap().created().ok()
    {
        let message = preview();
        assert!(message.contains("Git directory replaced"), "{message}");
    }
    fs::rename(project.join(".git"), root.join("replacement")).unwrap();
    assert!(preview().contains("Git unavailable"));
    fs::rename(root.join("saved"), project.join(".git")).unwrap();
    assert!(!preview().contains("Git directory replaced"));
}

#[test]
fn preview_remembers_each_sessions_first_repository_across_worktree_reuse() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("review");
    fs::create_dir(root.join("sessions")).unwrap();
    let git = |repo: &str, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(root.join(repo))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let preview = |id: &str| {
        let out = cli(root, &["codex", "__preview", &format!("S:codex:{id}")]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    for repo in ["alpha", "beta"] {
        git("", &["init", "-b", "main", repo]);
        git(repo, &["commit", "--allow-empty", "-m", repo]);
    }
    git("alpha", &["worktree", "add", "-b", "review", "../review"]);
    let transcript = root.join("sessions/old.jsonl");
    write_session(&transcript, "old", &project, "Original chat");
    assert!(!preview("old").contains("Repository changed"));
    git("review", &["checkout", "-b", "other"]);
    assert!(!preview("old").contains("Repository changed"));
    git("review", &["checkout", "--detach"]);
    assert!(!preview("old").contains("Repository changed"));
    git("alpha", &["worktree", "remove", "../review"]);
    assert!(preview("old").contains("Exists:   false"));
    git("beta", &["worktree", "add", "-b", "review", "../review"]);
    write_session(&transcript, "old", &project, "Updated transcript");
    write_session(
        &root.join("sessions/new.jsonl"),
        "new",
        &project,
        "New chat",
    );
    assert!(!preview("new").contains("Repository changed"));
    let warning = preview("old");
    assert!(warning.contains("Repository changed"), "{warning}");
    assert!(warning.contains("Saved:    alpha"), "{warning}");
    assert!(warning.contains("Current:  beta"), "{warning}");
    // A caller's Git environment must not redirect the workspace probe.
    let redirected = cli_command(root, &["codex", "__preview", "S:codex:old"])
        .env("GIT_DIR", root.join("alpha/.git"))
        .env("GIT_WORK_TREE", root.join("alpha"))
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&redirected.stdout).contains("Current:  beta"));

    // Browsing another transcript store with the same IDs must not erase the first.
    let other = root.join("other-sessions");
    fs::create_dir(&other).unwrap();
    write_session(
        &other.join("other.jsonl"),
        "old",
        &project,
        "Different store",
    );
    let separate = cli_command(root, &["codex", "__preview", "S:codex:old"])
        .env("CODEX_SESSION_HUB_SESSION_ROOT", other)
        .output()
        .unwrap();
    assert!(separate.status.success());
    assert!(!String::from_utf8_lossy(&separate.stdout).contains("Repository changed"));
    assert!(preview("old").contains("Saved:    alpha"));
    let uncached = cli_command(root, &["codex", "__preview", "S:codex:old"])
        .env("CODEX_SESSION_HUB_DISABLE_CACHE", "1")
        .output()
        .unwrap();
    assert!(uncached.status.success());
    assert!(!String::from_utf8_lossy(&uncached.stdout).contains("Repository changed"));
    git("beta", &["worktree", "remove", "../review"]);
    git("alpha", &["worktree", "add", "../review", "review"]);
    assert!(!preview("old").contains("Repository changed"));
    assert!(preview("new").contains("Repository changed"));
}

#[test]
fn cached_queries_refresh_live_git_branch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let run_git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&project)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run_git(&["init", "--initial-branch=initial"]);
    fs::create_dir(root.join("sessions")).unwrap();
    write_session(
        &root.join("sessions/chat.jsonl"),
        "chat",
        &project,
        "Review the current implementation",
    );
    assert!(query(root).contains("project @ initial"));
    run_git(&["symbolic-ref", "HEAD", "refs/heads/updated"]);
    assert!(query(root).contains("project @ updated"));
}

#[test]
fn explicit_provider_command_never_prompts_for_a_provider() {
    let temp = tempfile::tempdir().unwrap();
    let output = cli(temp.path(), &["codex", "help"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("csx cleanup"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("Select CLI"));
}

#[test]
fn query_aware_preview_replaces_a_stale_selection_during_reload() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("sessions")).unwrap();
    write_session(
        &root.join("sessions/first.jsonl"),
        "first",
        &root.join("alpha"),
        "Review the account settings implementation",
    );
    write_session(
        &root.join("sessions/second.jsonl"),
        "second",
        &root.join("beta"),
        "Release the compatibility update",
    );
    let output = cli(
        root,
        &[
            "--provider",
            "codex",
            "__preview",
            "--query",
            "title:Release",
            "S:codex:first",
        ],
    );
    assert!(output.status.success());
    let preview = String::from_utf8(output.stdout).unwrap();
    assert!(preview.contains("Release the compatibility update"));
    assert!(!preview.contains("Review the account settings implementation"));

    let output = cli(
        root,
        &[
            "--provider",
            "codex",
            "__preview",
            "--query",
            "title:no-such-session",
            "S:codex:first",
        ],
    );
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout).unwrap().trim().is_empty());
}

#[test]
fn browsing_survives_an_unavailable_cache_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("sessions")).unwrap();
    write_session(
        &root.join("sessions/chat.jsonl"),
        "chat",
        &root.join("project"),
        "Review the current implementation",
    );
    let blocked = root.join("blocked-cache");
    fs::write(&blocked, "this is a file, not a directory").unwrap();
    let output = cli_command(root, &["--provider", "codex", "__query"])
        .env("CODEX_SESSION_HUB_CACHE_ROOT", &blocked)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("S:codex:chat"));
}

#[test]
fn claude_cache_refreshes_appended_messages_and_history_fallbacks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("sessions")).unwrap();
    let first = json!({
        "sessionId": "claude-cache-test", "cwd": root.join("project"),
        "timestamp": "2026-01-01T10:00:00Z", "gitBranch": "initial"
    });
    let source = root.join("sessions/chat.jsonl");
    fs::write(&source, format!("{first}\n")).unwrap();
    let history = root.join("history.jsonl");
    let entry =
        json!({"sessionId": "claude-cache-test", "display": "First title from Claude history"});
    fs::write(&history, format!("{entry}\n")).unwrap();
    let query_claude = || {
        let output = cli(root, &["--provider", "claude", "__query"]);
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let initial = query_claude();
    assert!(initial.contains("First title from Claude history"));
    assert_eq!(initial, query_claude());
    let entry =
        json!({"sessionId": "claude-cache-test", "display": "Updated title from Claude history"});
    fs::write(&history, format!("{entry}\n")).unwrap();
    assert!(query_claude().contains("Updated title from Claude history"));
    let message = json!({
        "sessionId": "claude-cache-test", "timestamp": "2026-01-02T10:00:00Z",
        "type": "user", "message": {"content": "A new user request after the cache was created"}
    });
    fs::write(&source, format!("{first}\n{message}\n")).unwrap();
    assert!(query_claude().contains("A new user request after the cache was created"));
}

#[cfg(unix)]
#[test]
fn cleanup_skips_a_scan_that_resumes_during_selection() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::time::{Duration, SystemTime};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("sessions")).unwrap();
    let source = root.join("sessions/scan.jsonl");
    write_session(
        &source,
        "scan",
        Path::new("/tmp/codex-security-scans-test/repo/run/output"),
        "Review a generated security scan session",
    );
    fs::File::open(&source)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(10 * 86400))
        .unwrap();

    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let fake_fzf = bin.join("fzf");
    fs::write(
        &fake_fzf,
        "#!/bin/sh\nIFS= read -r row\ntouch \"$ASH_TEST_SESSION\"\nprintf '%s\\n' \"$row\"\n",
    )
    .unwrap();
    fs::set_permissions(&fake_fzf, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let mut child = cli_command(
        root,
        &["--provider", "codex", "cleanup", "--security-scans"],
    )
    .env("PATH", path)
    .env("ASH_TEST_SESSION", &source)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    child.stdin.take().unwrap().write_all(b"DELETE\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(source.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Skipped 1 groups"));
}

#[test]
fn antigravity_empty_summary_uses_local_transcript_fallback_and_pins_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let conn = antigravity_fixture(root);
    let project = root.join("Sicilia café project");
    conn.execute(
        "INSERT INTO conversation_summaries VALUES ('ag-untitled', '', '', '2026-12-21 21:46:00+00:00', ?1)",
        [json!([reqwest::Url::from_directory_path(&project)
            .unwrap()
            .as_str()])
        .to_string()],
    )
    .unwrap();
    fs::copy(
        root.join("sessions/conversations/ag-chat.db"),
        root.join("sessions/conversations/ag-untitled.db"),
    )
    .unwrap();
    let tx_dir = root.join("sessions/brain/ag-untitled/.system_generated/logs");
    fs::create_dir_all(&tx_dir).unwrap();
    fs::write(
        tx_dir.join("transcript.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"USER_INPUT","content":"<USER_REQUEST>\nDiagnosing random PC reboots on Linux\n</USER_REQUEST>"}),
            json!({"type":"PLANNER_RESPONSE","model":"gemini-3-pro"})
        ),
    )
    .unwrap();

    let out = cli(root, &["antigravity", "__query"]);
    assert!(out.status.success());
    let rows = String::from_utf8(out.stdout).unwrap();
    assert!(
        rows.contains("Diagnosing random PC reboots on Linux"),
        "expected transcript fallback title in rows: {rows}"
    );
    assert!(!rows.contains("Antigravity CLI session ag-untitled"));

    // Pin and unpin CLI commands roundtrip cleanly.
    assert!(
        cli(root, &["antigravity", "pin", "ag-untitled"])
            .status
            .success()
    );
    let idx: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("config/antigravity-index.json")).unwrap())
            .unwrap();
    assert_eq!(
        idx["providers"]["antigravity"]["sessions"]["ag-untitled"]["pinned"],
        true
    );
    assert!(
        cli(root, &["antigravity", "unpin", "ag-untitled"])
            .status
            .success()
    );
    let idx: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("config/antigravity-index.json")).unwrap())
            .unwrap();
    assert!(
        idx["providers"]["antigravity"]["sessions"]
            .get("ag-untitled")
            .is_none()
    );
}

#[cfg(unix)]
#[test]
fn cross_provider_resume_new_and_cd_tokens_work_through_resume_handler() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("workspace");
    fs::create_dir(&project).unwrap();
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    for native in ["codex", "agy"] {
        let p = bin.join(native);
        fs::write(
            &p,
            format!("#!/bin/sh\nprintf 'BIN={native} ARGS=%s CWD=%s\\n' \"$*\" \"$PWD\"\n"),
        )
        .unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();

    // Cross-provider resume from `csx` to Antigravity:
    let cross = cli_command(
        root,
        &[
            "codex",
            "--resume",
            "__ash_resume__:antigravity:ag-123",
            "--project-path",
            project.to_str().unwrap(),
        ],
    )
    .env("PATH", &path)
    .output()
    .unwrap();
    assert!(
        cross.status.success(),
        "{}",
        String::from_utf8_lossy(&cross.stderr)
    );
    let out = String::from_utf8(cross.stdout).unwrap();
    assert!(out.contains("BIN=agy ARGS=--conversation ag-123"), "{out}");

    // New chat token:
    let fresh = cli_command(
        root,
        &[
            "codex",
            "--resume",
            "__ash_new__:codex",
            "--project-path",
            project.to_str().unwrap(),
        ],
    )
    .env("PATH", &path)
    .output()
    .unwrap();
    assert!(
        fresh.status.success(),
        "{}",
        String::from_utf8_lossy(&fresh.stderr)
    );
    let out = String::from_utf8(fresh.stdout).unwrap();
    assert!(out.contains("BIN=codex ARGS=--cd "), "{out}");

    // Open-dir-only token returns immediately with success:
    let cd_only = cli_command(
        root,
        &[
            "codex",
            "--resume",
            "__ash_cd__",
            "--project-path",
            project.to_str().unwrap(),
        ],
    )
    .env("PATH", &path)
    .output()
    .unwrap();
    assert!(cd_only.status.success());
    assert!(cd_only.stdout.is_empty());
}
