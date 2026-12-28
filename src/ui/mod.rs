//! The app's views. The window owns the shell; each surface renders from its
//! state through `impl FlowApp`.

pub mod about;
pub mod actions;
pub mod board;
pub mod board_model;
pub mod changes_model;
pub mod chrome;
pub mod copy;
pub mod detail;
pub mod document;
pub mod flow_chain;
pub mod flow_compose;
pub mod flow_detail;
pub mod flow_facts;
pub mod graph;
pub mod history;
pub mod new_run;
pub mod palette;
pub mod preflight;
pub mod repo_flows;
pub mod repos;
pub mod repos_add;
pub mod review_modal;
pub mod run;
pub mod run_explain;
pub mod run_help;
pub mod run_timing;
pub mod runs;
pub mod screens;
pub mod search;
pub mod select;
pub mod shortcuts;
pub mod source_preview;
pub mod status_group;
pub mod task_read;
pub mod view_state;
pub mod window;

pub(crate) use copy::plural;
