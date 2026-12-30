<h1 align="center">Agent Session Hub</h1>

<p align="center">
  Unified native terminal hub to find, preview, hand off, and resume AI coding sessions across Codex, Claude, OpenCode, and Antigravity.
</p>

<p align="center">
  <a href="https://github.com/vinzify/Agent-Session-Hub/actions/workflows/ci.yml"><img src="https://github.com/vinzify/Agent-Session-Hub/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="https://github.com/vinzify/Agent-Session-Hub/releases/latest"><img src="https://img.shields.io/github/v/release/vinzify/Agent-Session-Hub" alt="Latest release"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
  <a href="https://hub.xerj.org/contributors/vinzify"><img src="https://hub.xerj.org/contributors/vinzify/badge.svg" alt="XERJ Corpus Hub contributor"></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#everyday-use">Usage</a> ·
  <a href="#cross-ai-handoff--quick-actions">Handoff</a> ·
  <a href="#storage-cleanup">Storage cleanup</a> ·
  <a href="#supported-providers">Providers</a> ·
  <a href="#google-antigravity-cli">Antigravity</a> ·
  <a href="./CONTRIBUTING.md">Contribute</a>
</p>

Agent Session Hub is a native Rust TUI and CLI for **Codex CLI, Claude Code,
OpenCode, and Google Antigravity CLI**.
It unifies local session history across all four AIs into a fast, truecolor
native terminal interface (`ratatui`), groups conversations by workspace,
previews recent turns, exports Cross-AI handoff packets, and reopens sessions
from the right project directory.

![Unified native TUI showing cross-AI provider tabs, pinned chats, live status, expanded agent tree, storage heat, and a rich multi-turn preview pane](./docs/images/session-picker.png)

*Actual terminal capture using fictional multi-provider projects and sessions.*

## Why use it?

- **One hub across every AI.** Run `sessionhub` to search and browse Codex,
  Claude, OpenCode, and Antigravity together with color-coded provider pills
  and live tabs (`Shift+Tab` / `Ctrl-P` / mouse click) — or jump straight in
  with `csx`, `clx`, `opx`, or `agx`.
- **Instant multi-token & deep transcript search.** Plain typing matches
  titles, aliases, previews, projects, branches, and models simultaneously
  (`atlas passkey`, `p:agy`, `is:pinned`, `is:live`). Press `Ctrl-F` (or
  type `in:<term>`) to grep inside full conversations across JSONL, OpenCode
  SQLite, and Antigravity's `conversations_fts` index.
- **Rich multi-turn previews & Cross-AI Handoff.** See the latest user and
  assistant turns, model badge, turn/step count, and chat-vs-agent storage bar
  in the scrollable preview pane. Press `Ctrl-X` to generate a Markdown handoff
  packet and jump straight into another AI with your context copied.
- **Keep history readable & pinned.** Pin (`Ctrl-B`) active chats to the top,
  spot live running sessions (`● LIVE`), expand connected agent trees inline
  (`→` / `Ctrl-A`) without losing your cursor or search query, and collapse
  generated Codex security scans.
- **Built-in Storage Cleanup Dashboard.** Press `Ctrl-K` (or `F2`) inside the
  hub to inspect reclaimable space, old agents/scans, and recovery backup
  totals — or sort the list by largest storage (`Ctrl-S`).
- **Zero external UI dependency.** The native TUI works out of the box on
  Linux, macOS, and Windows without requiring `fzf` (pass `--fzf` or set
  `AGENT_SESSION_HUB_UI=fzf` if you ever prefer the legacy `fzf` picker).

## Install

**macOS / Linux**

```sh
curl -fsSL https://github.com/vinzify/Agent-Session-Hub/releases/latest/download/install.sh | sh
```

**Windows PowerShell**

```powershell
irm https://github.com/vinzify/Agent-Session-Hub/releases/latest/download/install.ps1 | iex
```

You only need at least one supported coding CLI in your `PATH`. The native TUI
runs with zero external dependencies (`fzf` 0.29+ is optional and only needed
if you opt into `--fzf` / `AGENT_SESSION_HUB_UI=fzf`). The installer adds
`sessionhub`, `csx`, `clx`, `opx`, and `agx`, and sets up shell integration.
Reload your shell using the command printed by the installer.

Ubuntu 22.04's packaged `fzf` 0.29 is supported. Interactive compatibility is
checked in CI against fzf 0.29.0 and 0.67.0.

Upgrading from v0.4.x or v0.5.0? Run `sessionhub update`, then
`sessionhub providers` once: the new version adds missing shortcuts such as `agx`
automatically. No installer rerun is needed. Updates run by v0.5.1 and newer
perform that migration immediately. Installations older than v0.4.0 still need
the installer once to enable terminal updates. See [installation details](./docs/install.md).

### Updates from the terminal

Check the installed version with `sessionhub version`, `sessionhub --version`,
`sessionhub -V`, or `sessionhub -v`. The same forms work through provider shortcuts.
Lowercase `-v` is supported from v0.6.1. After upgrading, refresh older Bash/fish
provider functions with `sessionhub install-shell` and reopen your terminal.

```sh
sessionhub version
sessionhub check-update    # Check now, without installing anything
sessionhub update          # Confirm, verify, and install the latest stable release
```

`csx`, `clx`, `opx`, and `agx` accept these commands too. Interactive browsing checks for
updates in the background at most once per day and shows a terminal notice when
a newer stable release is known. It never installs updates automatically or
interrupts a running coding session. Short picker visits may show the result on
your next launch. Searching, previews, and non-interactive commands do not check.

The updater verifies the archive's SHA-256 against the release's `SHA256SUMS`,
replaces the installed binary/launcher copies, and leaves session data, aliases,
and shell profiles alone. Missing shortcuts are created automatically in your
recorded launcher directory; existing files and symlinks are never overwritten
by shortcut migration. Windows uses a helper after the updater process exits;
close other hub processes if Windows blocks replacement. Recovery is attempted
if a launcher replacement fails. Source/package-manager builds should use their
own installation method.

Set `AGENT_SESSION_HUB_NO_UPDATE_CHECK=1` to disable automatic checks; explicit
`check-update` still works. No GitHub account/token is required. Checks contact
GitHub with the app version, not your conversations or project paths.

## Everyday use

Open the unified cross-AI hub, or go straight to a specific provider tab:

```sh
sessionhub          # Unified cross-AI TUI (All providers)
sessionhub .        # Filter immediately to the current directory / repo
sessionhub auth     # Search across all 4 AIs for "auth"
csx                 # Start on Codex CLI tab
clx                 # Start on Claude Code tab
opx                 # Start on OpenCode tab
agx                 # Start on Google Antigravity CLI (agy) tab
sessionhub --fzf    # Optional legacy fzf picker fallback
```

Workspaces and conversations appear in order of recent activity. The date column
shows the last update, so a resumed conversation moves back toward the top.
With shell integration, opening a session also changes your shell to its project
directory; a missing directory prevents launch.

If you reuse a worktree path for another repository, the native picker and
`--fzf` preview show **Repository changed** with the saved and current project
names. You can still press Enter to resume. Switching branches or creating
another worktree of the same repository keeps the picker quiet.

If the checkout changes **while the picker is open**, Enter refreshes the
native picker so you can review the new selection before opening it. In
`--fzf` mode, reopen the picker. A missing directory still prevents launch.

From **v0.6.3**, the hub and native CLI use the selected workspace and report it
to supported local terminals so directory-based headers (including Konsole) refresh
before the chat opens. Spaces, Unicode, and URL-special characters are handled
without replacing your custom tab-title format. Windows Terminal also receives
its native directory notification. Missing workspaces stop the launch instead
of silently using the original folder.
SSH sessions retain their shell's remote-directory reporting rather than sending
a potentially misleading local-folder hint.

Shell functions keep your shell in the selected workspace after the chat exits.
A direct binary launch such as `sessionhub codex` cannot change its parent
shell, so its directory notification is restored to the original folder on exit.
Already-installed provider functions remain compatible; run
`sessionhub install-shell` and reload your shell to get the newer explicit-path
and missing-directory guards.

### Search

Type inside the picker, or pass a query when launching it:

```sh
sessionhub atlas passkey
sessionhub .
csx browse repo:atlas
clx browse branch:main
opx browse in:migration
agx browse is:pinned
```

| Query | Matches |
| --- | --- |
| `atlas passkey` | Multi-word AND across titles, aliases, previews, projects, branches, models, and agent names |
| `.` | Filter to sessions matching the current working directory / Git repo |
| `in:term` or `grep:term` | Deep full-transcript search across JSONL logs, OpenCode SQLite, and Antigravity FTS5 |
| `p:agy` / `p:codex` / `p:claude` / `p:opc` | Filter by AI provider (`provider:`) |
| `repo:atlas` or `r:atlas` | Repository or project name |
| `branch:main` or `b:main` | Branch name |
| `title:release` or `t:release` | Conversation title or alias; also agent names and paths |
| `is:pinned` / `is:live` | Only pinned (`★`) or currently active (`● LIVE`) sessions |
| `12` or `#12` | Conversation numbers beginning with `12` |

### Picker shortcuts

| Key | Action |
| --- | --- |
| `Enter` / Double-click | Resume the selected conversation; a workspace row opens its latest chat |
| `→` / `←` / `Ctrl-A` | Expand or collapse a connected agent tree or workspace inline |
| `Shift+Tab` / `Ctrl-P` / Click tab | Switch AI provider tabs (`All` · `AGY` · `CDX` · `CLD` · `OPC`) |
| `Ctrl-F` | Toggle Deep Transcript Grep mode across full conversations |
| `Ctrl-B` | Pin or unpin (`★`) the selected chat to the top |
| `Ctrl-S` / `Ctrl-G` | Cycle Sort (`Recent` / `Largest` / `Agents`) & Grouping (`Workspace` / `Project` / `Timeline`) |
| `Ctrl-W` | Toggle Current Working Directory filter |
| `Ctrl-N` / `Ctrl-O` | Start a new AI chat in the workspace / open workspace folder (`cd`) only |
| `Ctrl-Y` / `Ctrl-X` | Quick Copy menu / Cross-AI Handoff Markdown export & switch |
| `Ctrl-K` / `F2` | Open the built-in Storage Cleanup & Recovery Dashboard |
| `Tab` | Mark multiple rows for batch deletion |
| `Ctrl-E` / `Ctrl-R` | Rename the selected session inline / reset its alias |
| `Ctrl-D` | Confirm and safely delete selected local history |
| `Shift+↑/↓` / `Alt+J/K` / Wheel | Scroll the rich Preview pane |
| `F1` / `?` | Open the full shortcuts & search syntax overlay |
| `Esc` | Clear active filters first, then close the picker |

Searching for an agent keeps its parent conversation visible. Opening that agent
resumes the connected conversation. Claude agents without their root transcript
cannot be resumed separately. Deleting a root includes its connected agents.
For Claude, OpenCode, and Antigravity, deleting an expanded agent also includes
its connected descendants; Codex retains its single-agent-log deletion behavior.

Inside an **Antigravity chat**, `Ctrl+C` interrupts the current turn; it is not
the exit shortcut. Use `Ctrl+D` with an empty prompt to exit the native CLI.
This differs from `Ctrl+D` **in the hub picker**, which starts a deletion review.
The hub prints this reminder when resuming an Antigravity conversation and, on
Unix, keeps waiting when the native CLI handles a terminal interrupt.
Windows console launches likewise keep the hub waiting while Antigravity handles
Ctrl+C/Ctrl+Break; the native CLI's controls are unchanged.

### Cross-AI Handoff & quick actions

Switching AIs mid-task used to mean re-explaining your repo, branch, and recent
context from scratch. Highlight any conversation and press **`Ctrl-X`** to open
the **Cross-AI Handoff Packet** modal:

![Cross-AI Handoff modal generating a Markdown context packet with one-key copy and provider launch](./docs/images/cross-ai-handoff.png)

*Actual terminal capture with fictional session data.*

- **`c` / `Enter`** copies the structured Markdown handoff (source AI, model,
  workspace, branch, and recent turns) straight to your clipboard (`wl-copy`,
  `xclip`, `xsel`, `pbcopy`, `clip`, or terminal OSC 52 over SSH).
- **`s`** saves the packet to a temporary `.md` file and copies its path.
- **`1`–`4`** copies the handoff to your clipboard and immediately opens a fresh
  chat in **Antigravity**, **Codex**, **Claude**, or **OpenCode** inside that
  exact workspace.
- Need something simpler? Press **`Ctrl-N`** to start a new chat in any
  workspace, **`Ctrl-O`** to `cd` into the folder without launching an AI, or
  **`Ctrl-Y`** to copy the resume command, session ID, workspace path, or latest
  assistant reply.

### Direct commands

```sh
csx rename <session-id> --name "Account recovery"
csx reset <session-id>
csx pin <session-id>
csx unpin <session-id>
csx delete <session-id>
csx doctor
```

Aliases are stored by Agent Session Hub. Preview any direct deletion first with
`delete <session-id> --dry-run`. Claude and Antigravity require confirmation (or
an explicit `--yes`); Codex and OpenCode retain their immediate direct-delete
behavior. `Ctrl-D` in the picker always asks for confirmation.
Run `csx help`, `clx help`, `opx help`, or `agx help` for commands, or
`sessionhub providers` to check provider availability.

## Storage cleanup

Agent histories can accumulate over time. The cleaner groups eligible logs by
parent chat or orphan workspace, with additional security-scan grouping for
Codex, and shows the size of the selected history.

Cross-provider agent trees, cleanup, and recoverable Claude/Antigravity deletion
are available in **v0.6.0 and newer**.

![Interactive cleaner showing old security-scan logs and agents grouped by their parent conversation](./docs/images/storage-cleanup.png)

*Actual terminal capture with fictional cleanup candidates.*

Start with a preview that leaves session files unchanged:

```sh
csx cleanup --dry-run
```

Then select the groups you want to remove:

```sh
csx cleanup
```

Press `Tab` to mark groups, `Enter` to review them, and type the exact word
`DELETE` to confirm removal. `Esc` cancels the picker. Claude and Antigravity
retain a compressed recovery backup; Codex and OpenCode do not use this backup
mechanism.

| Category | Default age | What cleanup removes |
| --- | --- | --- |
| Security scans (Codex only) | 7 days | Generated scan chats and agents within a recognized scan run |
| Linked agents | 30 days | Eligible agent logs; the parent chat is retained |
| Orphan agents | 7 days | Eligible agent logs whose root chat is missing |
| Chats (opt-in `--chats`) | 90 days | An old root chat and all its connected agents |

Normal root chats are preserved unless you explicitly supply `--chats`.
Whole-chat and scan groups qualify only when every member passes the age
threshold. Cleanup does not select a Claude/OpenCode/Antigravity ancestor whose
deletion would include a newer or undeletable child. Recognized active
Antigravity entries are excluded. Cleanup removes local CLI history, not project
files or scan report directories. Groups that change during review are skipped
and can be reviewed again.

OpenCode ancestors with hidden archived descendants are not eligible for hub
deletion; manage those families through OpenCode so hidden history is not
silently included in a cascading delete. Alternate OpenCode stores selected via
the hub's session-root override are browse-only: the native CLI does not share
that setting, so the hub will not risk deleting from a different database.

Filter by category or choose a different retention period:

```sh
csx cleanup --security-scans
csx cleanup --dry-run --agents --older-than 90d
csx cleanup --orphans --older-than 7d
clx cleanup --dry-run --agents --older-than 60d
opx cleanup --dry-run --chats --older-than 180d
agx cleanup --dry-run --chats --older-than 90d
csx cleanup --help
```

You can combine category flags. Ages accept hours, days, or weeks (`12h`, `7d`,
`4w`); a bare number means days. Cleanup runs only when requested.

### Recoverable local-history deletion

Antigravity browsing and offline history management are supported on **Linux,
macOS, and Windows**. The following fixes and exit workflows ship in **v0.6.2**.
If an interrupted native write leaves missing or malformed workspace metadata,
the browser skips only that unresolvable entry and still lists valid chats. It
does not guess a workspace, rewrite the index, or delete the skipped history.
Hidden descendants remain protected from parent deletion. A damaged database or
unsupported index schema still produces an error; use Antigravity's own controls
to resolve incomplete entries.

Claude and Antigravity deletion is an **offline operation**: the provider and
its background processes must exit before history is edited. Blocker messages
show process names and PIDs, never private command-line arguments. Unrelated
editors' language servers and exited zombie processes are not treated as active
Antigravity writers.

On **Linux**, interactive Antigravity deletion can offer a separate, default-no
confirmation to close the selected chat first. The hub verifies the native
executable, current-user ownership, and open conversation database files; it
does not trust launch arguments that may be stale after `/resume` or `/fork`.
With explicit consent, it sends `SIGTERM`, waits up to five seconds, and reloads
the history before creating a recovery backup. A current turn may be interrupted;
existing project edits are not reverted. The hub never escalates to a force-kill.

Unselected, shared, IDE, or unidentifiable writer processes are **not stopped**.
Exit those manually with `Ctrl+D` in the relevant native CLI. Since offline
deletion edits Antigravity's shared index, even another open chat can block it.
Automatic closing is not available on macOS/Windows; cleanup and recovery never
stop processes on any platform. On **all three platforms**, `--wait-for-exit`
waits up to 60 seconds while you close the listed apps normally, then refreshes
the selection before deletion. Interactive deletion offers this safe waiting
flow when auto-close is unavailable. Ctrl+C cancels the waiting hub command;
no process is stopped by waiting. A failed shutdown, changed agent selection,
changed files, symlinks, busy index, or unknown schema prevents deletion. Prefer
Antigravity's own history controls if the hub refuses a newer store format.

```sh
agx delete <session-id> --dry-run
agx delete <session-id> --yes
# All platforms: exit listed native chats normally; delete after rechecking.
agx delete <session-id> --yes --wait-for-exit
# Linux: explicitly allow verified selected-chat shutdown too.
# --yes alone never grants permission to stop a running process.
agx delete <session-id> --yes --close-running

sessionhub antigravity recovery list
sessionhub antigravity recovery restore <backup-id>
sessionhub antigravity recovery purge <backup-id>
```

Use `sessionhub claude recovery ...` for Claude. Restore refuses to overwrite
newer history and requires the original configured session root. Purge asks for
`PURGE` confirmation; `--yes` bypasses that prompt. These generic commands work
with older shell functions; refresh optional shortcut functions with
`sessionhub install-shell` and reload your shell to use `agx recovery` / `clx recovery`.

Each deletion creates a private compressed backup under the hub's configuration
directory, containing the selected files, relevant metadata, and aliases. It
remains until **you explicitly purge it**, even after a restore. Review backups
regularly: compression reduces their size but does not guarantee immediate disk
space savings. Purging is irreversible. Run `agx doctor` or `clx doctor` to see
the recovery location. Backups contain private conversation data, not just titles.

The scope is the terminal app's saved history, like Codex—not your project,
account, or separate IDE/cloud copy. Claude removes the transcript and files in
its owned session subtree (including agent sidecars/tool-result files); Antigravity removes
selected conversation DB/WAL/SHM files and their local summary/search/cache
entries. Shared prompt history, unrelated caches, annotations, and artifacts are
not an all-traces-erased target. Imported IDE conversations are local copies;
the original must be managed in the IDE. Recovery is currently available only
for the new Claude and Antigravity deletion paths.

## Supported providers

| Capability | Codex CLI (`csx`) | Claude Code (`clx`) | OpenCode (`opx`) | Antigravity CLI (`agx`) |
| --- | --- | --- | --- | --- |
| Unified TUI tabs, search & resume | Yes | Yes | Yes | Yes |
| Recent-turn preview & model badge | Yes | Yes | Yes | Yes (`transcript.jsonl` + index) |
| Deep full-transcript grep (`Ctrl-F` / `in:`) | Yes (JSONL) | Yes (JSONL) | Yes (SQLite) | Yes (FTS5) |
| Workspace grouping, aliases & pins (`★`) | Yes | Yes | Yes | Yes |
| Live session indicator (`● LIVE`) | — | — | — | Yes |
| Cross-AI Markdown handoff (`Ctrl-X`) | Yes | Yes | Yes | Yes |
| Per-session storage sizes | File size | File size | Estimated payload size | DB + WAL/SHM files |
| Local session deletion | Yes | Yes (offline + recovery) | Yes (native CLI) | Yes (offline + recovery) |
| Connected agent trees | Yes | Yes | Yes | Yes |
| Security-scan grouping | Yes | — | — | — |
| Age-based storage cleanup (`Ctrl-K`) | Yes | Yes | Yes | Yes |

OpenCode stores sessions in a shared SQLite database. Its displayed sizes are
estimates of session payloads, not guaranteed disk space reclaimed by deletion.
From **v0.6.4**, the reader supports both legacy and v2 session layouts without
modifying or migrating the native database. When v2 is present, leftover legacy
rows are not merged back into the picker. Recorded branch metadata is optional; when absent,
the hub uses the workspace's current Git branch.

Agent grouping uses recorded parent relationships; it cannot reconstruct missing
lineage. Antigravity forks are independent chats, not automatically classified as
subagents. Per-session sizes exclude the hub's recovery backups; Claude sizes
measure transcript bytes, not the entire owned session subtree.

### Google Antigravity CLI

Available in v0.5.0 and newer.

Install Google's `agy` CLI separately and start a conversation there first. Then:

```sh
agx
agx browse title:release
sessionhub antigravity       # Same provider, without the shortcut
agx doctor
```

Browsing reads `~/.gemini/antigravity-cli/conversation_summaries.db` in read-only
mode and resumes a selection with [`agy --conversation <id>`](https://antigravity.google/docs/cli/commands/resume/).
Titles, short previews, workspace paths, and last activity come from that index;
the hub does not decode the private protobuf step data. Only indexed conversations
with a local `conversations/<id>.db` file and a file-URI workspace are shown.
Older IDE-only history and remote-only entries are not listed as CLI sessions.
Use Antigravity's own `/resume` import flow to bring IDE conversations into its
CLI store first. Multi-workspace conversations use their first local workspace.

Sizes include the individual database and any `-wal` / `-shm` companion files,
not the shared summary index, artifacts, or caches. Browsing never checkpoints
or deletes Antigravity databases. Aliases are hub-local. Explicit offline
deletion updates only the selected known local records after saving a recovery
backup; it does not invoke undocumented provider RPCs. See
[recoverable deletion](#recoverable-local-history-deletion) for safeguards and limits.

**Upgrading an existing installation:** v0.5.1 automatically adds missing
shortcuts, including `agx`, without changing your shell profile. When upgrading
through the older v0.4.x/v0.5.0 updater, run an existing command such as
`sessionhub providers` after the update to trigger the one-time migration.
Subsequent updates run migration immediately. The new shortcut works without
reloading the shell. To also refresh optional shell functions that change your
parent shell's directory, run `sessionhub install-shell` and reload your shell.

For a non-default CLI store, set `CODEX_SESSION_HUB_ANTIGRAVITY_SESSION_ROOT` to
the directory containing `conversation_summaries.db` and `conversations/`.

## Performance and local data

Alias files are not disposable caches. Invalid JSON, unsupported schema versions,
or unknown alias fields now produce an error and are left untouched. Repair the
file or restore a known-good backup; do not delete it if you need its aliases.
Alias saves use flushed, same-directory atomic replacements to prevent truncated
writes. Conversation logs are separate from this index.

Codex and Claude session metadata is cached in your operating system's cache
directory under `agent-session-hub`. Only new or changed logs are reparsed;
removed logs disappear on the next load. Aliases, relative ages, project
existence, and Git information are refreshed each time.

For all providers, the hub caches the first local Git common directory it sees
for each session. It also checks the directory creation time when available
and the inode on Unix, so it can flag a replacement at the same path.
This is a hint, not proof of identity. Swaps before the first observation,
cleared history, and reused filesystem identifiers can hide a change.
The check never reads remote URLs or writes to the repository.

The cache contains identifiers, paths, timestamps, and short previews. It can be
removed and will rebuild automatically. Set `CODEX_SESSION_HUB_DISABLE_CACHE=1`
to bypass it, or `CODEX_SESSION_HUB_CACHE_ROOT` to choose another cache directory.
See [architecture and configuration](./docs/architecture.md) for details.

## Build and contribute

Rust is required only when building from source:

```sh
git clone https://github.com/vinzify/Agent-Session-Hub.git
cd Agent-Session-Hub
cargo test --locked
./install.sh
```

On Windows, use `.\install.ps1` for the local install.

Read [CONTRIBUTING.md](./CONTRIBUTING.md) for development and release guidance.
Bug reports are welcome in [GitHub Issues](https://github.com/vinzify/Agent-Session-Hub/issues);
include your OS, provider, and the output of the relevant `doctor` command.

The [Antigravity CLI integration](https://github.com/vinzify/Agent-Session-Hub/commit/9b009912324fbae0f78dd944c9fbfcf67dd1918d)
was selected for the [XERJ Corpus Hub](https://hub.xerj.org/corpus/vinzify--agent-session-hub)
as a reference implementation for coding agents, with attribution to this project
and its author. [View the contributor listing](https://hub.xerj.org/contributors/vinzify).

Licensed under the [MIT License](./LICENSE).
