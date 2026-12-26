//! warp-flow — the desktop app over the flow engine. The library boundary
//! exists so the headless probes (`tests/`) can build the real window.

pub mod app;
pub mod assets;
pub mod author_host;
pub mod door;
pub mod explain;
pub mod host;
pub mod instance;
pub mod isolation_chat_host;
pub mod isolation_install;
pub mod logging;
pub mod notify;
pub mod paths;
pub mod repo_facts;
pub mod run_archive;
pub mod run_create;
pub mod run_delete;
pub mod run_effort;
pub mod store;
pub mod theme;
pub mod ui;
