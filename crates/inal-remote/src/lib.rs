//! inalterm's remote terminals: wire protocol, paired-device store, pairing and PIN math, and the iroh server and client.

pub use iroh::{EndpointAddr, SecretKey as Secret};

pub mod auth;
pub mod client;
pub mod lan;
pub mod link;
pub mod proto;
pub mod secret;
pub mod server;
pub mod store;

use anyhow::Result;
use std::time::Duration;

use iroh::{
    Endpoint, RelayMode, RelayUrl, SecretKey,
    endpoint::{QuicTransportConfig, presets},
};
use iroh_mdns_address_lookup::MdnsAddressLookup;

/// A connection that hears nothing for this long is over (a phone that vanished without closing is noticed then).
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// How often an idle connection sends a keep-alive (well inside `IDLE_TIMEOUT`, so a quiet but healthy one lives on).
pub const KEEP_ALIVE: Duration = Duration::from_secs(4);

/// The mDNS service name inalterm computers advertise and look for on the LAN.
pub const LAN_SERVICE: &str = "inalterm";

/// Binds the production endpoint: n0's defaults (DNS lookup and relays), or only `relay` when one is given, plus LAN
/// discovery. A computer that shares (`serve`) accepts `proto::ALPN` and advertises itself on the LAN; a client only
/// looks.
pub async fn bind_endpoint(key: SecretKey, relay: Option<&str>, serve: bool, advertise: bool) -> Result<Endpoint> {
    let transport = QuicTransportConfig::builder()
        .max_idle_timeout(Some(IDLE_TIMEOUT.try_into()?))
        .keep_alive_interval(KEEP_ALIVE)
        .build();
    let mut builder = Endpoint::builder(presets::N0).secret_key(key).transport_config(transport);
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
