//! The app's isolation chat bridge: one explicit **Edit with Agent** turn
//! over a fresh external session.
//!
//! The UI talks only to the injected [`IsolationChat`] closure and calls it
//! off the UI thread. The production closure is the only place here that
//! ensures `warp-agent` for the isolation chat; a probe swaps in a fake that
//! returns a scripted proposal and never touches a door or a model.

use std::sync::Arc;

use warp_flow_core::author::DraftCancel;
use warp_flow_core::door::{DoorClient, read_catalog};
use warp_flow_core::isolation::chat::{self, ChatReply, ChatRequest};

/// One isolation chat turn: the request plus the cancel flag the UI can flip.
pub type IsolationChat =
    Arc<dyn Fn(&ChatRequest, &DraftCancel) -> Result<ChatReply, String> + Send + Sync>;

/// The production chat: ensure the protocol-4 headless runtime, read the door
/// catalog passively, and run one session in the core isolation chat contract.
///
/// Called only from an explicit Send in the isolation chat panel; nothing
/// passive or render-side reaches this closure.
pub fn real_chat() -> IsolationChat {
    Arc::new(|request, cancel| {
        let client = DoorClient::ensure_started().map_err(|error| error.to_string())?;
        let catalog = read_catalog().map_err(|error| error.to_string())?;
        let env = crate::isolation_install::machine_env();
        chat::run_chat(request, &catalog, &env, client, cancel).map_err(|error| error.to_string())
    })
}
