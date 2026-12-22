//! inalterm's remote terminals: wire protocol, paired-device store, pairing and PIN math, and the iroh server and client.

pub mod auth;
pub mod client;
pub mod link;
pub mod proto;
pub mod secret;
pub mod server;
pub mod store;

use anyhow::Result;
use iroh::{
    Endpoint, RelayMode, RelayUrl, SecretKey,
    endpoint::presets,
};
use iroh_mdns_address_lookup::MdnsAddressLookup;

/// The mDNS service name inalterm computers advertise and look for on the LAN.
pub const LAN_SERVICE: &str = "inalterm";

/// Binds the production endpoint: n0's defaults (DNS lookup and relays), or only `relay` when one is given, plus LAN
/// discovery. A computer that shares (`serve`) accepts `proto::ALPN` and advertises itself on the LAN; a client only
/// looks.
pub async fn bind_endpoint(key: SecretKey, relay: Option<&str>, serve: bool, advertise: bool) -> Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::N0).secret_key(key);
    if serve {
        builder = builder.alpns(vec![proto::ALPN.to_vec()]);
    }
    if let Some(url) = relay.and_then(|r| r.trim().parse::<RelayUrl>().ok()) {
        builder = builder.relay_mode(RelayMode::custom([url]));
    }
    let endpoint = builder.bind().await?;
    // LAN discovery is a convenience: a machine without a usable network card still works through the relay
    match MdnsAddressLookup::builder().service_name(LAN_SERVICE).advertise(advertise).build(endpoint.id()) {
        Ok(mdns) => {
            if let Ok(lookup) = endpoint.address_lookup() {
                lookup.add(mdns);
            }
        }
        Err(e) => eprintln!("inal-remote: no LAN discovery: {e}"),
    }
    Ok(endpoint)
}
