mod antigravity;
mod app;
mod atomic;
mod browser;
mod cache;
mod cleanup;
mod config;
mod formatting;
mod git;
mod local_store;
mod paths;
mod provider;
mod provider_process;
mod session;
mod shell;
mod terminal;
mod transcript;
mod tui;
mod update;

use anyhow::Result;

fn main() -> Result<()> {
    app::run()
}
