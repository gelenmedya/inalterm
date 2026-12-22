//! Remote terminals in the app: the bridge from the iroh server to the session host (`bridge`). Windows only for now:
//! the Mac has no session host to bridge to yet.

// (the service that uses it comes with the next commit)
#[allow(dead_code)]
pub mod bridge;
