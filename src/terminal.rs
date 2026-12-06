//! Report the active workspace without replacing user-configured tab titles.
//! Notifications go only to a terminal on stderr, never selection/query stdout.
use anyhow::{Context, Result};
use std::{
    env,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

pub struct Workspace {
    original: PathBuf,
    active: PathBuf,
}

impl Workspace {
    pub fn enter(project: Option<&str>) -> Result<Self> {
        let original = env::current_dir().context("read launcher working directory")?;
        if let Some(project) = project.filter(|p| !p.trim().is_empty()) {
            // Change the hub as well as the child: terminal process-group
            // inspection can otherwise keep seeing the original hub directory.
            env::set_current_dir(project).with_context(|| {
                format!(
                    "Cannot open workspace {:?}; no CLI launched",
                    Path::new(project)
                )
            })?;
        }
        let mut workspace = Self {
            active: original.clone(),
            original,
        };
        workspace.active = env::current_dir().context("read selected workspace directory")?;
        notify_directory(&workspace.active);
        Ok(workspace)
    }

    pub fn path(&self) -> &Path {
        &self.active
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // A binary cannot cd its parent shell. Direct launches return to the
        // original shell folder; shell functions already changed it before us.
        if let Err(error) = env::set_current_dir(&self.original) {
            let _ = writeln!(
                io::stderr(),
                "Could not restore launcher working directory: {error}"
            );
            return;
        }
        notify_directory(&self.original);
    }
}

fn directory_report(path: &Path, windows_terminal: bool) -> Option<String> {
    // File-URL encoding prevents workspace names containing control characters,
    // spaces, #, %, or Unicode from terminating/injecting a terminal sequence.
    let uri = reqwest::Url::from_file_path(path).ok()?;
    let mut report = format!("\x1b]7;{uri}\x1b\\");
    if windows_terminal {
        // Windows Terminal also supports ConEmu's native-path notification.
        // It has no URL encoding: refuse control characters and quote injection.
        if let Some(path) = path
            .to_str()
            .filter(|p| !p.chars().any(|c| c.is_control() || c == '"'))
        {
            report.push_str(&format!("\x1b]9;9;\"{path}\"\x1b\\"));
        }
    }
    Some(report)
}

fn notify_directory(path: &Path) {
    let mut stderr = io::stderr().lock();
    if !stderr.is_terminal() || env::var("TERM").as_deref() == Ok("dumb") {
        return;
    }
    // An authority-less file URL denotes this machine. Do not misreport an
    // SSH server's path as a local folder in the client terminal/new tabs.
    if env::var_os("SSH_CONNECTION").is_some() || env::var_os("SSH_TTY").is_some() {
        return;
    }
    let windows_terminal = cfg!(windows) && env::var_os("WT_SESSION").is_some();
    // Do not write ANSI escapes into legacy Windows consoles without a known
    // VT-capable host. Unix terminals safely ignore unsupported OSC messages.
    if cfg!(windows) && !windows_terminal && env::var_os("TERM").is_none() {
        return;
    }
    if let Some(report) = directory_report(path, windows_terminal) {
        // Terminal metadata is best effort; a closed output stream must not
        // prevent the provider from starting or mask its exit status.
        let _ = stderr.write_all(report.as_bytes());
        let _ = stderr.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_encoded_workspace_without_overwriting_title_formats() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Sicilia café #1 % [draft]");
        let report = directory_report(&path, false).unwrap();
        assert!(report.starts_with("\x1b]7;file://"));
        assert!(report.ends_with("\x1b\\"));
        assert!(report.contains("%20"));
        assert!(report.contains("%23"));
        assert!(report.contains("%25"));
        assert!(report.contains("caf%C3%A9"));
        let uri = &report[4..report.len() - 2];
        assert_eq!(
            reqwest::Url::parse(uri).unwrap().to_file_path().unwrap(),
            path
        );
        assert!(!report.contains("\x1b]0;"));
        assert!(!report.contains("\x1b]2;"));
    }

    #[cfg(unix)]
    #[test]
    fn unusual_path_bytes_cannot_inject_terminal_commands() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let path = Path::new(OsStr::from_bytes(b"/tmp/evil\x07\x1b]2;injected\n\xff"));
        let report = directory_report(path, false).unwrap();
        assert_eq!(report.bytes().filter(|b| *b == 0x1b).count(), 2);
        assert!(!report.contains('\x07'));
        assert!(!report.contains('\n'));
        assert!(report.contains("%1B"));
        assert!(report.contains("%FF"));
    }

    #[test]
    fn windows_native_report_is_quoted_and_rejects_control_injection() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("workspace with spaces");
        let report = directory_report(&path, true).unwrap();
        assert!(report.contains(&format!("\x1b]9;9;\"{}\"\x1b\\", path.display())));
        for unsafe_name in ["quote\"injection", "escape\x1b", "bell\x07", "line\nfeed"] {
            let report = directory_report(&root.path().join(unsafe_name), true).unwrap();
            assert!(!report.contains("\x1b]9;9;"));
            assert_eq!(report.bytes().filter(|b| *b == 0x1b).count(), 2);
        }
        assert!(directory_report(Path::new("relative"), false).is_none());
    }
}
