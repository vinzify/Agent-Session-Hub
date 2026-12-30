use crate::paths::normalize_path;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Default)]
pub struct GitContext {
    pub repo_root: String,
    pub checkout: Option<Checkout>,
    pub repo_name: String,
    pub branch_name: String,
    pub branch_display: String,
    pub is_detached_head: bool,
    pub workspace_key: String,
}

fn branch_display(branch_name: &str, detached: bool) -> String {
    if !branch_name.trim().is_empty() {
        return branch_name.trim().to_string();
    }
    if detached {
        return "detached".to_string();
    }
    String::new()
}

fn workspace_key(repo_root: &str, branch_name: &str, project_path: &str) -> String {
    [repo_root, branch_name, project_path]
        .into_iter()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("|")
}

fn project_name(value: &str) -> String {
    Path::new(value)
        .file_name()
        .and_then(|part| part.to_str())
        .unwrap_or(value)
        .to_string()
}

pub fn workspace_label(
    repo_name: &str,
    branch_display: &str,
    project_name_value: &str,
    project_path: &str,
    repo_root: &str,
) -> String {
    if repo_name.trim().is_empty() {
        return project_name_value.to_string();
    }

    let mut label = repo_name.to_string();
    if !branch_display.trim().is_empty() {
        label = format!("{label} @ {branch_display}");
    }

    let normalized_project = normalize_path(project_path);
    let normalized_root = normalize_path(repo_root);
    if !normalized_project.is_empty()
        && !normalized_root.is_empty()
        && normalized_project != normalized_root
    {
        let leaf = project_name(&normalized_project);
        if !leaf.trim().is_empty() && leaf != repo_name {
            label = format!("{label} / {leaf}");
        }
    }

    label
}

// A linked worktree's own .git file is temporary. Its common directory is
// shared across branches and worktrees. Never inspect or store remote URLs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Checkout {
    dir: String,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: u64,
}

fn workspace_git(path: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(path)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR");
    git
}

fn repository(path: &Path) -> Option<(String, Checkout)> {
    let output = workspace_git(path)
        .args(["rev-parse", "--show-toplevel", "--git-common-dir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut paths = std::str::from_utf8(&output.stdout).ok()?.lines();
    let root = paths.next()?;
    let dir = paths.next()?;
    if dir.is_empty() || paths.next().is_some() {
        return None; // Ambiguous paths containing newlines.
    }
    let dir = path.join(dir).canonicalize().ok()?;
    let metadata = dir.metadata().ok()?;
    let checkout = Checkout {
        dir: dir.to_str()?.to_owned(),
        created: metadata.created().ok(),
        #[cfg(unix)]
        inode: std::os::unix::fs::MetadataExt::ino(&metadata),
    };
    Some((normalize_path(root), checkout))
}

impl Checkout {
    pub fn at(path: &str) -> Option<Self> {
        repository(Path::new(path)).map(|(_, checkout)| checkout)
    }

    pub fn change(&self, current: Option<&Self>) -> Option<CheckoutChange> {
        match current {
            Some(new) if self.dir != new.dir => Some(CheckoutChange::new(&self.dir, &new.dir)),
            Some(new) if self == new => None,
            _ => Some(CheckoutChange {
                title: if current.is_some() {
                    "Git directory replaced"
                } else {
                    "Git unavailable"
                },
                saved: project_name(CheckoutChange::label(&self.dir).to_str()?)
                    .replace(char::is_control, "�"),
                current: None,
            }),
        }
    }
}

pub fn get_git_context(path: &str, cache: &mut HashMap<String, GitContext>) -> GitContext {
    let normalized = normalize_path(path);
    let default_workspace_key = normalized.to_ascii_lowercase();
    if normalized.is_empty() {
        return GitContext {
            workspace_key: default_workspace_key,
            ..GitContext::default()
        };
    }

    if let Some(cached) = cache.get(&normalized) {
        return cached.clone();
    }

    let default = GitContext {
        workspace_key: default_workspace_key,
        ..GitContext::default()
    };

    let path_obj = Path::new(&normalized);
    if !path_obj.exists() {
        cache.insert(normalized, default.clone());
        return default;
    }

    let context = match repository(path_obj) {
        Some((repo_root, checkout)) => {
            let branch_output = workspace_git(path_obj)
                .args(["branch", "--show-current"])
                .output();
            let branch_name = match branch_output {
                Ok(branch) if branch.status.success() => {
                    String::from_utf8_lossy(&branch.stdout).trim().to_string()
                }
                _ => String::new(),
            };
            let is_detached_head = branch_name.trim().is_empty();
            let branch_display = branch_display(&branch_name, is_detached_head);
            GitContext {
                repo_name: project_name(&repo_root),
                workspace_key: workspace_key(&repo_root, &branch_display, &normalized),
                repo_root,
                checkout: Some(checkout),
                branch_name,
                branch_display,
                is_detached_head,
            }
        }
        None => default,
    };

    cache.insert(normalized, context.clone());
    context
}

pub fn apply_recorded_branch(
    git_context: &GitContext,
    project_path: &str,
    recorded_branch_name: &str,
    recorded_detached_head: bool,
) -> GitContext {
    if recorded_branch_name.trim().is_empty() && !recorded_detached_head {
        return git_context.clone();
    }

    let branch_name = if recorded_detached_head {
        String::new()
    } else {
        recorded_branch_name.trim().to_string()
    };
    let branch_display = branch_display(&branch_name, recorded_detached_head);
    GitContext {
        checkout: git_context.checkout.clone(),
        repo_root: git_context.repo_root.clone(),
        repo_name: git_context.repo_name.clone(),
        branch_name,
        branch_display: branch_display.clone(),
        is_detached_head: recorded_detached_head,
        workspace_key: workspace_key(&git_context.repo_root, &branch_display, project_path),
    }
}

pub fn _assert_result(_: Result<()>) {}

#[derive(Clone, Debug)]
pub struct CheckoutChange {
    pub saved: String,
    pub current: Option<String>,
    pub title: &'static str,
}

impl CheckoutChange {
    fn label(path: &str) -> &Path {
        let path = Path::new(path);
        if path.ends_with(".git") {
            path.parent().unwrap_or(path)
        } else {
            path
        }
    }
    fn new(saved: &str, current: &str) -> Self {
        let (old, new) = (Self::label(saved), Self::label(current));
        // Include enough of the parent path to distinguish two clones named alike.
        let count = 1 + old
            .components()
            .rev()
            .zip(new.components().rev())
            .take_while(|(left, right)| left == right)
            .count();
        let display = |path: &Path| {
            let skipped = path.components().count().saturating_sub(count);
            path.components()
                .skip(skipped)
                .collect::<std::path::PathBuf>()
                .to_string_lossy()
                .replace(char::is_control, "�")
        };
        Self {
            saved: display(old),
            current: Some(display(new)),
            title: "Repository changed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkout_labels_distinguish_same_named_repos_without_exposing_the_full_path() {
        let change = CheckoutChange::new("work/client/app/.git", "work/server/app/.git");
        assert_eq!(Path::new(&change.saved), Path::new("client/app"));
        assert_eq!(
            Path::new(change.current.as_ref().unwrap()),
            Path::new("server/app")
        );
    }
}
