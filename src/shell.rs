use crate::formatting::escape_sh_single_quotes;
use crate::paths::{detect_posix_profile, ensure_parent, launcher_root, powershell_profile_path};
use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

const MARKER_START: &str = "# >>> Agent Session Hub >>>";
const MARKER_END: &str = "# <<< Agent Session Hub <<<";

#[derive(Clone, Debug)]
pub struct ShellInstallResult {
    pub launcher_root: PathBuf,
    pub profile_path: PathBuf,
}

fn replace_marked_block(path: &Path, block: &str) -> Result<()> {
    ensure_parent(path)?;
    let content = fs::read_to_string(path).unwrap_or_default();
    let updated = if let Some(start) = content.find(MARKER_START) {
        if let Some(end_relative) = content[start..].find(MARKER_END) {
            let end = start + end_relative + MARKER_END.len();
            let mut merged = String::new();
            merged.push_str(&content[..start]);
            if !merged.trim_end().is_empty() {
                merged.push('\n');
                merged.push('\n');
            }
            merged.push_str(block);
            if !content[end..].trim().is_empty() {
                merged.push('\n');
                merged.push('\n');
                merged.push_str(content[end..].trim());
                merged.push('\n');
            } else {
                merged.push('\n');
            }
            merged
        } else {
            block.to_string()
        }
    } else if content.trim().is_empty() {
        format!("{block}\n")
    } else {
        format!("{}\n\n{block}\n", content.trim_end())
    };
    fs::write(path, updated).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

fn remove_marked_block(path: &Path) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let content = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let Some(start) = content.find(MARKER_START) else {
        return Ok(false);
    };
    let Some(end_relative) = content[start..].find(MARKER_END) else {
        return Ok(false);
    };
    let end = start + end_relative + MARKER_END.len();
    let updated = format!("{}{}", &content[..start], &content[end..])
        .trim()
        .to_string();
    if updated.is_empty() {
        fs::remove_file(path).with_context(|| format!("remove {}", path.display()))?;
    } else {
        fs::write(path, format!("{updated}\n"))
            .with_context(|| format!("write {}", path.display()))?;
    }
    Ok(true)
}

fn posix_function(name: &str, passthrough: &[&str]) -> String {
    let passthrough_cases = passthrough
        .iter()
        .map(|value| format!("    {value})\n      shift\n      ;;"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        r#"{name}() {{
  case "${{1-}}" in
{passthrough_cases}
    doctor|rename|reset|pin|unpin|recovery|delete|cleanup|version|--version|-V|-v|check-update|update|help|--help|-h|install-shell|uninstall-shell|__*)
      command {name} "$@"
      return $?
      ;;
  esac

  local _ash_result
  _ash_result="$(command {name} __select "$@")" || return $?
  [ -z "$_ash_result" ] && return 0

  local _ash_project="${{_ash_result%%	*}}"
  local _ash_session="${{_ash_result#*	}}"

  if [ -n "$_ash_project" ]; then
    cd -- "$_ash_project" || return $?
  fi

  command {name} --resume "$_ash_session" --project-path "$PWD"
}}"#
    )
}

fn fish_function(name: &str) -> String {
    format!(
        r#"function {name}
    set first $argv[1]
    switch "$first"
        case browse
            set argv $argv[2..-1]
        case doctor rename reset pin unpin recovery delete cleanup help --help -h install-shell uninstall-shell version --version -V -v check-update update '__*'
            command {name} $argv
            return $status
    end

    set ash_result (command {name} __select $argv)
    if test -z "$ash_result"
        return 0
    end

    set ash_parts (string split \t -- "$ash_result")
    if test -n "$ash_parts[1]"
        cd -- "$ash_parts[1]"; or return $status
    end

    command {name} --resume "$ash_parts[2]" --project-path "$PWD"
end"#
    )
}

fn powershell_function(name: &str, provider: &str, exe: &str) -> String {
    format!(
        r#"function {name} {{
    $commandName = if ($args.Count -gt 0) {{ [string]$args[0] }} else {{ '' }}
    if ($commandName -eq 'browse') {{
        $args = @($args | Select-Object -Skip 1)
        $commandName = if ($args.Count -gt 0) {{ [string]$args[0] }} else {{ '' }}
    }}

    if ($commandName -in @('doctor', 'rename', 'reset', 'pin', 'unpin', 'recovery', 'delete', 'cleanup', 'version', '--version', '-V', '-v', 'check-update', 'update', 'help', '--help', '-h', 'install-shell', 'uninstall-shell') -or $commandName.StartsWith('__')) {{
        & '{exe}' --provider {provider} @args
        return
    }}

    $result = & '{exe}' --provider {provider} __select @args
    if (-not $result) {{ return }}
    $parts = $result -split "`t", 2
    if ($parts.Length -ge 1 -and -not [string]::IsNullOrWhiteSpace($parts[0])) {{
        Set-Location -LiteralPath $parts[0] -ErrorAction Stop
    }}
    if ($parts.Length -ge 2 -and -not [string]::IsNullOrWhiteSpace($parts[1])) {{
        & '{exe}' --provider {provider} --resume $parts[1] --project-path $PWD.ProviderPath
    }}
}}"#
    )
}

pub fn cmd_launcher_content(exe_name: &str, provider: &str) -> String {
    format!(
        "@echo off\r\n\
setlocal\r\n\
set \"ASH_EXE=%~dp0{exe_name}\"\r\n\
set \"ASH_COMMAND=%~1\"\r\n\
\r\n\
if /I \"%ASH_COMMAND%\"==\"browse\" (\r\n\
  shift\r\n\
  set \"ASH_COMMAND=%~1\"\r\n\
)\r\n\
\r\n\
if /I \"%ASH_COMMAND%\"==\"doctor\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"version\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"--version\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"-V\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"-v\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"check-update\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"update\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"rename\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"reset\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"pin\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"unpin\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"delete\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"cleanup\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"recovery\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"help\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"--help\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"-h\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"install-shell\" goto passthrough\r\n\
if /I \"%ASH_COMMAND%\"==\"uninstall-shell\" goto passthrough\r\n\
if \"%ASH_COMMAND:~0,2%\"==\"__\" goto passthrough\r\n\
\r\n\
:select\r\n\
set \"ASH_PROJECT=\"\r\n\
set \"ASH_SESSION=\"\r\n\
for /f \"usebackq tokens=1,* delims=\t\" %%A in (`\"%ASH_EXE%\" --provider {provider} __select %*`) do (\r\n\
  set \"ASH_PROJECT=%%A\"\r\n\
  set \"ASH_SESSION=%%B\"\r\n\
)\r\n\
\r\n\
if not defined ASH_SESSION exit /b 0\r\n\
if defined ASH_PROJECT (\r\n\
  cd /d \"%ASH_PROJECT%\"\r\n\
  if errorlevel 1 exit /b 1\r\n\
)\r\n\
\"%ASH_EXE%\" --provider {provider} --resume \"%ASH_SESSION%\" --project-path \"%CD%\"\r\n\
exit /b %ERRORLEVEL%\r\n\
\r\n\
:passthrough\r\n\
\"%ASH_EXE%\" --provider {provider} %*\r\n\
exit /b %ERRORLEVEL%\r\n"
    )
}

pub fn install_cmd_launchers(exe_path: &Path) -> Result<PathBuf> {
    let launcher_root = exe_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(launcher_root);
    fs::create_dir_all(&launcher_root)
        .with_context(|| format!("create {}", launcher_root.display()))?;
    let exe_name = exe_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("agent-session-hub.exe");
    let launchers = [
        ("csx.cmd", cmd_launcher_content(exe_name, "codex")),
        ("clx.cmd", cmd_launcher_content(exe_name, "claude")),
        ("opx.cmd", cmd_launcher_content(exe_name, "opencode")),
        ("agx.cmd", cmd_launcher_content(exe_name, "antigravity")),
        (
            "sessionhub.cmd",
            "@echo off\r\n\"%~dp0agent-session-hub.exe\" %*\r\n".to_string(),
        ),
    ];
    for (name, content) in launchers {
        let path = launcher_root.join(name);
        fs::write(&path, content).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(launcher_root)
}

fn posix_sessionhub_function() -> String {
    r#"sessionhub() {
  case "${1-}" in
    codex|csx|claude|clx|opencode|opx|antigravity|agx|providers|doctor|version|--version|-V|-v|check-update|update|help|--help|-h|install-shell|uninstall-shell|--menu|--fzf|--provider|__*)
      command sessionhub "$@"
      return $?
      ;;
    browse)
      shift
      ;;
  esac

  local _ash_result
  _ash_result="$(command sessionhub __select "$@")" || return $?
  [ -z "$_ash_result" ] && return 0

  local _ash_project="${_ash_result%%	*}"
  local _ash_session="${_ash_result#*	}"

  if [ -n "$_ash_project" ]; then
    cd -- "$_ash_project" || return $?
  fi

  command sessionhub --resume "$_ash_session" --project-path "$PWD"
}"#.to_string()
}

fn fish_sessionhub_function() -> String {
    r#"function sessionhub
    set first $argv[1]
    switch "$first"
        case browse
            set argv $argv[2..-1]
        case codex csx claude clx opencode opx antigravity agx providers doctor version --version -V -v check-update update help --help -h install-shell uninstall-shell --menu --fzf --provider '__*'
            command sessionhub $argv
            return $status
    end

    set ash_result (command sessionhub __select $argv)
    if test -z "$ash_result"
        return 0
    end

    set ash_parts (string split \t -- "$ash_result")
    if test -n "$ash_parts[1]"
        cd -- "$ash_parts[1]"; or return $status
    end

    command sessionhub --resume "$ash_parts[2]" --project-path "$PWD"
end"#.to_string()
}

pub fn install_posix_shell_integration(shell_name: Option<&str>) -> Result<ShellInstallResult> {
    let launcher_root = launcher_root();
    fs::create_dir_all(&launcher_root)
        .with_context(|| format!("create {}", launcher_root.display()))?;
    let profile_path = detect_posix_profile();

    let block = if profile_path.ends_with("config.fish") || shell_name == Some("fish") {
        format!(
            "{MARKER_START}\nset -gx PATH \"{}\" $PATH\n{}\n{}\n{}\n{}\n{}\n{MARKER_END}",
            launcher_root.display(),
            fish_sessionhub_function(),
            fish_function("csx"),
            fish_function("clx"),
            fish_function("opx"),
            fish_function("agx"),
        )
    } else {
        format!(
            "{MARKER_START}\nexport PATH='{}':$PATH\n{}\n{}\n{}\n{}\n{}\n{MARKER_END}",
            escape_sh_single_quotes(&launcher_root.to_string_lossy()),
            posix_sessionhub_function(),
            posix_function("csx", &["browse"]),
            posix_function("clx", &["browse"]),
            posix_function("opx", &["browse"]),
            posix_function("agx", &["browse"]),
        )
    };
    replace_marked_block(&profile_path, &block)?;
    Ok(ShellInstallResult {
        launcher_root,
        profile_path,
    })
}

pub fn uninstall_posix_shell_integration() -> Result<PathBuf> {
    let profile_path = detect_posix_profile();
    let _ = remove_marked_block(&profile_path)?;
    Ok(profile_path)
}

fn powershell_sessionhub_function(exe: &str) -> String {
    format!(
        r#"function sessionhub {{
    $commandName = if ($args.Count -gt 0) {{ [string]$args[0] }} else {{ '' }}
    if ($commandName -eq 'browse') {{
        $args = @($args | Select-Object -Skip 1)
        $commandName = if ($args.Count -gt 0) {{ [string]$args[0] }} else {{ '' }}
    }}

    if ($commandName -in @('codex', 'csx', 'claude', 'clx', 'opencode', 'opx', 'antigravity', 'agx', 'providers', 'doctor', 'version', '--version', '-V', '-v', 'check-update', 'update', 'help', '--help', '-h', 'install-shell', 'uninstall-shell', '--menu', '--fzf', '--provider') -or $commandName.StartsWith('__')) {{
        & '{exe}' @args
        return
    }}

    $result = & '{exe}' __select @args
    if (-not $result) {{ return }}
    $parts = $result -split "`t", 2
    if ($parts.Length -ge 1 -and -not [string]::IsNullOrWhiteSpace($parts[0])) {{
        Set-Location -LiteralPath $parts[0] -ErrorAction Stop
    }}
    if ($parts.Length -ge 2 -and -not [string]::IsNullOrWhiteSpace($parts[1])) {{
        & '{exe}' --resume $parts[1] --project-path $PWD.ProviderPath
    }}
}}"#
    )
}

pub fn powershell_profile_block(exe_path: &Path) -> String {
    let exe = exe_path.display().to_string();
    let launcher_root = exe_path
        .parent()
        .unwrap_or(exe_path)
        .display()
        .to_string()
        .replace('\'', "''");
    format!(
        r#"{MARKER_START}
if (($env:Path -split ';') -notcontains '{launcher_root}') {{
    $env:Path = "{launcher_root};$env:Path"
}}
{}
{}
{}
{}
{}
{MARKER_END}"#,
        powershell_sessionhub_function(&exe),
        powershell_function("csx", "codex", &exe),
        powershell_function("clx", "claude", &exe),
        powershell_function("opx", "opencode", &exe),
        powershell_function("agx", "antigravity", &exe),
    )
}

pub fn install_powershell_shell_integration(exe_path: &Path) -> Result<PathBuf> {
    let profile_path = powershell_profile_path();
    replace_marked_block(&profile_path, &powershell_profile_block(exe_path))?;
    Ok(profile_path)
}

pub fn uninstall_powershell_shell_integration() -> Result<PathBuf> {
    let profile_path = powershell_profile_path();
    let _ = remove_marked_block(&profile_path)?;
    Ok(profile_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_block_passes_through_management_commands() {
        let block = powershell_profile_block(Path::new("/tmp/agent-session-hub"));
        assert!(block.contains("$env:Path = \"/tmp;$env:Path\""));
        assert!(block.contains("--provider codex @args"));
        assert!(block.contains("--provider opencode __select @args"));
        assert!(block.contains("--provider opencode --resume"));
        assert!(block.contains("function agx"));
        assert!(block.contains("--provider antigravity __select @args"));
        assert!(block.contains("--provider antigravity --resume"));
        assert!(block.contains("$commandName -eq 'browse'"));
    }

    #[test]
    fn cmd_block_selects_then_resumes() {
        let block = cmd_launcher_content("agent-session-hub.exe", "claude");
        assert!(block.contains("--provider claude __select"));
        assert!(block.contains("--provider claude --resume"));
        assert!(block.contains("goto passthrough"));
        assert!(block.contains("--project-path \"%CD%\""));
        assert!(block.contains("if errorlevel 1 exit /b 1"));
        let powershell = powershell_profile_block(Path::new("hub.exe"));
        assert!(powershell.contains("Set-Location -LiteralPath $parts[0] -ErrorAction Stop"));
        assert!(powershell.contains("--project-path $PWD.ProviderPath"));
        assert!(fish_function("csx").contains("cd -- \"$ash_parts[1]\"; or return $status"));
        for command in [
            "version",
            "--version",
            "-V",
            "-v",
            "check-update",
            "update",
            "recovery",
        ] {
            assert!(block.contains(&format!("==\"{command}\" goto passthrough")));
            assert!(
                powershell_profile_block(Path::new("hub.exe")).contains(&format!("'{command}'"))
            );
            assert!(fish_function("csx").contains(command));
        }
    }

    #[cfg(unix)]
    #[test]
    fn bash_and_zsh_switch_parent_shell_and_pass_explicit_workspace_or_abort() {
        use std::{os::unix::fs::PermissionsExt, process::Command};
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("original");
        let selected = temp.path().join("Sicilia café #1 [draft]");
        let bin = temp.path().join("bin");
        for dir in [&original, &selected, &bin] {
            fs::create_dir(dir).unwrap();
        }
        let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))
        .unwrap();
        for name in ["csx", "clx", "opx", "agx"] {
            let stub = bin.join(name);
            fs::write(&stub, "#!/bin/sh\nif [ \"$1\" = __select ]; then printf '%s\\tfixture-session\\n' \"$SELECTED_WORKSPACE\"; else printf 'NATIVE_CWD=%s\\n' \"$PWD\"; printf 'ARG=%s\\n' \"$@\"; fi\n").unwrap();
            fs::set_permissions(stub, fs::Permissions::from_mode(0o755)).unwrap();
            let script = format!(
                "{}\n{name}\nresult=$?\nprintf 'SHELL_CWD=%s\\n' \"$PWD\"\nexit $result\n",
                posix_function(name, &["browse"])
            );
            for shell in ["bash", "zsh"] {
                if which::which(shell).is_err() {
                    continue;
                }
                if shell == "zsh"
                    && !Command::new(shell)
                        .args(["-f", "-c", "test -n \"${ZSH_VERSION-}\""])
                        .output()
                        .is_ok_and(|o| o.status.success())
                {
                    // Some workstations have a compatibility shim called zsh,
                    // not the real shell. macOS CI exercises genuine zsh.
                    continue;
                }
                for missing in [false, true] {
                    let project = if missing {
                        temp.path().join("missing")
                    } else {
                        selected.clone()
                    };
                    let flag = if shell == "bash" { "--norc" } else { "-f" };
                    let output = Command::new(shell)
                        .args([flag, "-c", &script])
                        .current_dir(&original)
                        .env("PATH", &path)
                        .env("SELECTED_WORKSPACE", &project)
                        .output()
                        .unwrap();
                    let text = String::from_utf8(output.stdout).unwrap();
                    assert_eq!(
                        output.status.success(),
                        !missing,
                        "{shell} {name}: {}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    let recorded_path = |prefix: &str| {
                        PathBuf::from(
                            text.lines()
                                .find_map(|line| line.strip_prefix(prefix))
                                .unwrap(),
                        )
                        .canonicalize()
                        .unwrap()
                    };
                    if missing {
                        assert!(!text.contains("NATIVE_CWD="), "{text}");
                        assert_eq!(
                            recorded_path("SHELL_CWD="),
                            original.canonicalize().unwrap()
                        );
                    } else {
                        let expected = selected.canonicalize().unwrap();
                        assert_eq!(recorded_path("NATIVE_CWD="), expected);
                        assert_eq!(recorded_path("SHELL_CWD="), expected);
                        let argument = text
                            .split_once("ARG=--project-path\nARG=")
                            .unwrap()
                            .1
                            .lines()
                            .next()
                            .unwrap();
                        assert_eq!(Path::new(argument).canonicalize().unwrap(), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn antigravity_launchers_use_the_hub_provider_not_the_agy_binary_name() {
        let temp = tempfile::tempdir().unwrap();
        install_cmd_launchers(&temp.path().join("agent-session-hub.exe")).unwrap();
        let cmd = fs::read_to_string(temp.path().join("agx.cmd")).unwrap();
        assert!(cmd.contains("--provider antigravity __select"));
        assert!(cmd.contains("--provider antigravity --resume"));
        assert!(posix_function("agx", &["browse"]).contains("command agx __select"));
        assert!(fish_function("agx").contains("command agx --resume"));
    }

    #[cfg(unix)]
    #[test]
    fn bash_routes_cleanup_to_the_binary_instead_of_the_picker() {
        let temp = tempfile::tempdir().unwrap();
        let launcher = temp.path().join("csx");
        fs::write(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
        let script = format!(
            "{}\ncsx cleanup --dry-run\n",
            posix_function("csx", &["browse"])
        );
        let path = std::env::join_paths(std::iter::once(temp.path().to_path_buf()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ))
        .unwrap();
        let output = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-c", &script])
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "cleanup\n--dry-run\n"
        );
        assert!(fish_function("csx").contains("delete cleanup help"));
        assert!(powershell_profile_block(Path::new("/tmp/hub")).contains("'cleanup'"));
        assert!(
            cmd_launcher_content("hub.exe", "codex").contains("==\"cleanup\" goto passthrough")
        );
        for command in [
            "version",
            "--version",
            "-V",
            "-v",
            "check-update",
            "update",
            "recovery",
        ] {
            let script = format!("{}\ncsx {command}\n", posix_function("csx", &["browse"]));
            let output = std::process::Command::new("bash")
                .args(["--noprofile", "--norc", "-c", &script])
                .env(
                    "PATH",
                    std::env::join_paths(std::iter::once(temp.path().to_path_buf()).chain(
                        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
                    ))
                    .unwrap(),
                )
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("{command}\n")
            );
        }
    }
}
