//! Remote terminals in the app: the bridge from the iroh server to the session host (`bridge`), what the windows tell
//! the host about their terminals (`meta`) and the service that runs the server (`service`). Windows only for now: the
//! Mac has no session host to bridge to yet.

pub mod bridge;
pub mod meta;
// (the actions are called by Settings › Remote and the device panel, which come next)
#[allow(dead_code)]
pub mod service;

/// Starts the remote service (see `service::init`).
pub fn init(cx: &mut gpui_kit::App) {
    service::init(cx);
}
