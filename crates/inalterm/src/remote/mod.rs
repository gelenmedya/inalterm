//! Remote terminals in the app: the bridge from the iroh server to the session host (`bridge`), what the windows tell
//! the host about their terminals (`meta`), the service that runs the server (`service`) and the interface to it: the title
//! bar's badge and the device panel (`ui`). Windows only for now: the Mac has no session host to bridge to yet.

pub mod bridge;
pub mod connect;
pub mod meta;
pub mod service;
pub mod ui;

/// Starts the remote service (see `service::init`).
pub fn init(cx: &mut gpui_kit::App) {
    service::init(cx);
}
