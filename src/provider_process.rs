//! History-writer diagnostics and deliberately bounded process shutdown.
//! Never stop a process by name, launch argument, working directory, or PID alone.
use crate::provider::ProviderKind;
use anyhow::{Context, Result, ensure};
use std::process::Command;

#[derive(Debug)]
pub struct Writer {
    pub pid: u32,
    pub name: String,
}

fn producer(provider: ProviderKind, name: &str, args: &str) -> bool {
    let name = name.replace('\\', "/");
    let name = name
        .rsplit('/')
        .next()
        .unwrap_or(&name)
        .to_ascii_lowercase();
    let args = args.to_ascii_lowercase();
    match provider {
        ProviderKind::Antigravity => {
            name == "agy"
                || name == "agy.exe"
                || name.starts_with("antigravity")
                // Other editors also ship language_server_* executables.
                || (name.starts_with("language_server") && args.contains("antigravity"))
        }
        ProviderKind::Claude => {
            matches!(
                name.as_str(),
                "claude" | "claude.exe" | "claude-code" | "claude-code.exe"
            ) || (matches!(name.as_str(), "node" | "node.exe" | "bun" | "bun.exe")
                && (args.contains("claude-code")
                    || args.contains("claude_agent_sdk")
                    || args.contains("claude-agent-sdk")))
        }
        _ => false,
    }
}

fn writer(provider: ProviderKind, pid: u32, name: &str, args: &str) -> Option<Writer> {
    producer(provider, name, args).then(|| Writer {
        pid,
        // Never expose command lines: they can contain credentials and prompts.
        name: name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || "._-/\\".contains(*c))
            .take(80)
            .collect(),
    })
}

#[cfg(not(windows))]
fn parse_ps(provider: ProviderKind, listing: &str) -> Result<Vec<Writer>> {
    let mut writers = Vec::new();
    for line in listing.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.split_whitespace();
        let pid = fields
            .next()
            .context("missing process ID")?
            .parse::<u32>()?;
        ensure!(pid > 0, "invalid process ID");
        let state = fields.next().context("missing process state")?;
        let name = fields.next().context("missing process name")?;
        if state.starts_with('Z') {
            continue; // Reaped later by its parent; cannot write history.
        }
        if let Some(writer) = writer(provider, pid, name, &fields.collect::<Vec<_>>().join(" ")) {
            writers.push(writer);
        }
    }
    Ok(writers)
}

pub fn writers(provider: ProviderKind) -> Result<Vec<Writer>> {
    if !matches!(provider, ProviderKind::Claude | ProviderKind::Antigravity) {
        return Ok(Vec::new());
    }
    #[cfg(not(windows))]
    {
        // Only this user's processes, including other terminals (not ps -A).
        let output = Command::new("ps")
            .args([
                "-x", "-o", "pid=", "-o", "stat=", "-o", "comm=", "-o", "args=",
            ])
            .output()
            .context("cannot verify running history writers; operation refused")?;
        ensure!(
            output.status.success(),
            "cannot inspect running history writers; operation refused"
        );
        parse_ps(provider, std::str::from_utf8(&output.stdout)?)
            .context("cannot parse running history writers; operation refused")
    }
    #[cfg(windows)]
    {
        let output = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); @(Get-CimInstance Win32_Process | Select-Object ProcessId,Name,CommandLine) | ConvertTo-Json -Compress"]).output().context("cannot verify running history writers; operation refused")?;
        ensure!(
            output.status.success(),
            "cannot inspect running history writers; operation refused"
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        let entries = match &value {
            serde_json::Value::Array(entries) => entries.iter().collect::<Vec<_>>(),
            serde_json::Value::Object(_) => vec![&value],
            serde_json::Value::Null => Vec::new(),
            _ => anyhow::bail!("unexpected process listing; operation refused"),
        };
        let mut writers = Vec::new();
        for entry in entries {
            let name = entry["Name"].as_str().unwrap_or("");
            let args = entry["CommandLine"].as_str().unwrap_or("");
            if producer(provider, name, args) {
                let pid = entry["ProcessId"]
                    .as_u64()
                    .and_then(|id| u32::try_from(id).ok())
                    .filter(|id| *id > 0)
                    .context("missing writer process ID")?;
                writers.push(writer(provider, pid, name, args).unwrap());
            }
        }
        Ok(writers)
    }
}

pub fn describe(writers: &[Writer]) -> String {
    let mut text = writers
        .iter()
        .take(8)
        .map(|w| format!("{} (PID {})", w.name, w.pid))
        .collect::<Vec<_>>()
        .join(", ");
    if writers.len() > 8 {
        text.push_str(&format!(", and {} more", writers.len() - 8));
    }
    text
}

pub fn ensure_idle(provider: ProviderKind) -> Result<()> {
    let writers = writers(provider)?;
    let hint = if provider == ProviderKind::Antigravity {
        "\nIn Antigravity, Ctrl+C interrupts a turn; Ctrl+D with an empty prompt exits the CLI.\nDeletion/restore edits a shared index, so other open Antigravity chats must also exit."
    } else {
        ""
    };
    ensure!(
        writers.is_empty(),
        "Close {} and its background processes before deleting or restoring local history.\nStill running: {}{}",
        provider.display_name(),
        describe(&writers),
        hint
    );
    Ok(())
}

pub fn wait_until_idle(provider: ProviderKind, timeout: std::time::Duration) -> Result<()> {
    wait_for_writers(timeout, || writers(provider))
}

fn wait_for_writers(
    timeout: std::time::Duration,
    mut probe: impl FnMut() -> Result<Vec<Writer>>,
) -> Result<()> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let active = probe()?;
        if active.is_empty() {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        ensure!(
            !remaining.is_zero(),
            "Timed out waiting for Antigravity to exit; no history deleted. Still running: {}",
            describe(&active)
        );
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(500)));
    }
}

// Stay alive while the foreground native CLI handles a terminal SIGINT. Without
// this, a native CLI that treats SIGINT as cancellation can outlive its hub
// parent, returning the user to a shell while the conversation is still open.
#[cfg(unix)]
struct InterruptGuard(libc::sigaction);

#[cfg(unix)]
impl InterruptGuard {
    fn new() -> Result<Self> {
        extern "C" fn keep_waiting(_: libc::c_int) {}
        // SAFETY: zero initializes these C structs; sigemptyset initializes the
        // mask. The handler does no work and accesses no memory or locks.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            let mut previous: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = keep_waiting as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            ensure!(
                libc::sigaction(libc::SIGINT, &action, &mut previous) == 0,
                "cannot protect Antigravity launcher from interruption: {}",
                std::io::Error::last_os_error()
            );
            // Caught handlers (unlike SIG_IGN) reset on exec, so the child gets
            // its normal SIGINT behavior and installs its own native handler.
            Ok(Self(previous))
        }
    }
}

#[cfg(unix)]
impl Drop for InterruptGuard {
    fn drop(&mut self) {
        // SAFETY: this is the original disposition returned by sigaction.
        unsafe {
            libc::sigaction(libc::SIGINT, &self.0, std::ptr::null_mut());
        }
    }
}

#[cfg(windows)]
struct InterruptGuard(bool);

#[cfg(windows)]
unsafe extern "system" fn keep_waiting_windows(event: u32) -> i32 {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
    // Console close/logoff/shutdown still follow normal OS handling. Native
    // child handlers are not modified; this only keeps its hub parent waiting.
    i32::from(matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT))
}

#[cfg(windows)]
impl InterruptGuard {
    fn new() -> Result<Self> {
        use std::io::IsTerminal;
        let registered = std::io::stdin().is_terminal();
        if registered {
            // SAFETY: static, non-panicking callback with the required ABI.
            ensure!(
                unsafe {
                    windows_sys::Win32::System::Console::SetConsoleCtrlHandler(
                        Some(keep_waiting_windows),
                        1,
                    )
                } != 0,
                "cannot protect Antigravity launcher from interruption: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(Self(registered))
    }
}

#[cfg(windows)]
impl Drop for InterruptGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: remove only the static handler registered by this guard.
            unsafe {
                windows_sys::Win32::System::Console::SetConsoleCtrlHandler(
                    Some(keep_waiting_windows),
                    0,
                );
            }
        }
    }
}

pub fn run_antigravity(command: &mut Command) -> Result<()> {
    #[cfg(any(unix, windows))]
    let _interrupt = InterruptGuard::new()?;
    let status = command.status().context("run agy")?;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        // A deliberate exit/stop is not a failed resume. SIGTERM is also used
        // by the separately confirmed close-before-delete flow.
        if matches!(status.signal(), Some(libc::SIGINT | libc::SIGTERM))
            || status.code() == Some(130)
        {
            return Ok(());
        }
    }
    #[cfg(windows)]
    if matches!(status.code(), Some(130 | -1073741510)) {
        return Ok(()); // STATUS_CONTROL_C_EXIT is normal user cancellation.
    }
    ensure!(status.success(), "Antigravity CLI resume failed ({status})");
    Ok(())
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::{
        collections::HashSet,
        fs,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::fs::MetadataExt,
        },
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };

    pub struct ClosePlan {
        processes: Vec<(Writer, OwnedFd)>,
        root: PathBuf,
        binary: PathBuf,
        ids: HashSet<String>,
    }

    fn open_pid(pid: u32) -> Result<OwnedFd> {
        // A pidfd stays bound to this process even after exit/PID reuse.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0u32) };
        ensure!(
            fd >= 0,
            "cannot safely track PID {pid}: {}; close it manually with Ctrl+D",
            std::io::Error::last_os_error()
        );
        // SAFETY: successful pidfd_open returned a new descriptor owned by us.
        Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
    }

    fn exited(fd: &OwnedFd) -> Result<bool> {
        let mut poll = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll points to one initialized pollfd, timeout is nonblocking.
        let result = unsafe { libc::poll(&mut poll, 1, 0) };
        ensure!(
            result >= 0,
            "cannot verify process exit: {}",
            std::io::Error::last_os_error()
        );
        Ok(poll.revents & (libc::POLLIN | libc::POLLHUP) != 0)
    }

    fn owns_only_selection(
        pid: u32,
        root: &Path,
        binary: &Path,
        ids: &HashSet<String>,
    ) -> Result<()> {
        let process = PathBuf::from(format!("/proc/{pid}"));
        // SAFETY: geteuid has no memory or ownership preconditions.
        ensure!(
            fs::metadata(&process)?.uid() == unsafe { libc::geteuid() },
            "PID {pid} belongs to another user"
        );
        let executable = fs::metadata(process.join("exe"))?;
        let expected = fs::metadata(binary)?;
        ensure!(
            executable.dev() == expected.dev() && executable.ino() == expected.ino(),
            "PID {pid} is not the installed agy executable; close it manually"
        );
        let conversations = root.join("conversations");
        let mut found = false;
        for entry in fs::read_dir(process.join("fd"))? {
            let path = match fs::read_link(entry?.path()) {
                Ok(path) => path,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if path.parent().and_then(Path::file_name)
                == Some(std::ffi::OsStr::new("conversations"))
            {
                ensure!(
                    path.parent() == Some(conversations.as_path()),
                    "PID {pid} also holds another conversation store; close it manually"
                );
            }
            if path.file_name() == Some(std::ffi::OsStr::new("conversation_summaries.db")) {
                ensure!(
                    path.parent() == Some(root),
                    "PID {pid} also holds another history index; close it manually"
                );
            }
            if let Ok(relative) = path.strip_prefix(&conversations) {
                let name = relative
                    .to_str()
                    .context("unrecognized conversation file")?;
                let id = name
                    .strip_suffix(".db")
                    .or_else(|| name.strip_suffix(".db-wal"))
                    .or_else(|| name.strip_suffix(".db-shm"));
                ensure!(
                    id.is_some_and(|id| ids.contains(id)),
                    "PID {pid} also holds unselected or unrecognized conversation files; close it manually"
                );
                found = true;
            }
        }
        ensure!(
            found,
            "cannot prove PID {pid} holds only the selected chat; close it manually with Ctrl+D (launch arguments are not proof after /resume or /fork)"
        );
        Ok(())
    }

    impl ClosePlan {
        pub fn prepare(writers: Vec<Writer>, root: &Path, ids: HashSet<String>) -> Result<Self> {
            let root = root.canonicalize()?;
            let binary =
                which::which("agy").context("agy not found; close Antigravity manually")?;
            let mut plan = Self {
                processes: Vec::new(),
                root,
                binary,
                ids,
            };
            // Validate every blocker before stopping any. A shared/unknown/IDE
            // writer requires manual exit; never stop unrelated work to proceed.
            for writer in writers {
                let fd = open_pid(writer.pid)?;
                if exited(&fd)? {
                    continue;
                }
                owns_only_selection(writer.pid, &plan.root, &plan.binary, &plan.ids)
                    .with_context(|| format!("Cannot close selected chats while {} may use the shared history index. No processes stopped; exit other chats with Ctrl+D first", describe(std::slice::from_ref(&writer))))?;
                plan.processes.push((writer, fd));
            }
            Ok(plan)
        }

        pub fn description(&self) -> String {
            self.processes
                .iter()
                .map(|(w, _)| format!("{} (PID {})", w.name, w.pid))
                .collect::<Vec<_>>()
                .join(", ")
        }

        pub fn stop(self) -> Result<()> {
            // Revalidate after the user prompt, before sending any signals.
            for (writer, fd) in &self.processes {
                if !exited(fd)? {
                    owns_only_selection(writer.pid, &self.root, &self.binary, &self.ids)?;
                }
            }
            for (writer, fd) in &self.processes {
                if exited(fd)? {
                    continue;
                }
                owns_only_selection(writer.pid, &self.root, &self.binary, &self.ids)?;
                // SAFETY: owned pidfd; a null siginfo requests normal SIGTERM.
                let result = unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        fd.as_raw_fd(),
                        libc::SIGTERM,
                        std::ptr::null::<libc::siginfo_t>(),
                        0u32,
                    )
                };
                ensure!(
                    result == 0
                        || std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH),
                    "cannot request Antigravity exit: {}",
                    std::io::Error::last_os_error()
                );
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if self
                    .processes
                    .iter()
                    .map(|(_, fd)| exited(fd))
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .all(|done| done)
                {
                    return Ok(());
                }
                ensure!(
                    Instant::now() < deadline,
                    "Antigravity did not exit within 5 seconds; no history deleted. Close it manually; the hub will not force-kill it"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::ClosePlan;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_handler_only_handles_cancel_not_console_close_or_shutdown() {
        for event in 0..=6 {
            assert_eq!(
                unsafe { keep_waiting_windows(event) },
                i32::from(event <= 1)
            );
        }
    }

    #[test]
    fn wait_is_read_only_bounded_and_propagates_probe_failures() {
        use std::time::Duration;
        assert!(wait_for_writers(Duration::ZERO, || Ok(Vec::new())).is_ok());
        assert!(
            wait_for_writers(Duration::ZERO, || Ok(vec![Writer {
                pid: 12,
                name: "agy".into()
            }]))
            .unwrap_err()
            .to_string()
            .contains("no history deleted")
        );
        assert!(
            wait_for_writers(Duration::ZERO, || anyhow::bail!("probe failed"))
                .unwrap_err()
                .to_string()
                .contains("probe failed")
        );
    }
    #[test]
    fn producers_do_not_match_unrelated_language_servers_or_shell_arguments() {
        assert!(producer(ProviderKind::Antigravity, "agy", ""));
        assert!(producer(
            ProviderKind::Antigravity,
            "language_server_linux_x64",
            "/antigravity/bin/language_server_linux_x64"
        ));
        assert!(!producer(
            ProviderKind::Antigravity,
            "language_server_linux_x64",
            "/other-editor/language_server_linux_x64"
        ));
        assert!(!producer(ProviderKind::Antigravity, "agx", "agy"));
        assert!(!producer(
            ProviderKind::Claude,
            "bash",
            "claude mention in a script"
        ));
        assert!(producer(
            ProviderKind::Claude,
            "node",
            "/npm/claude-code/cli.js"
        ));
    }

    #[cfg(not(windows))]
    #[test]
    fn process_parser_ignores_zombies_and_keeps_credentials_out_of_diagnostics() {
        let writers = parse_ps(
            ProviderKind::Antigravity,
            "12 Z agy [agy] <defunct>\n34 Sl agy agy --token secret\n56 S bash echo agy",
        )
        .unwrap();
        assert_eq!(writers.len(), 1);
        assert_eq!(describe(&writers), "agy (PID 34)");
        assert!(parse_ps(ProviderKind::Antigravity, "unreadable listing").is_err());
    }
}
