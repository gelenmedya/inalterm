//! Finding inalterms on the local network (iroh's mDNS lookup, the same service name `bind_endpoint` announces on).

use futures::StreamExt as _;
use iroh::{EndpointAddr, EndpointId};
use iroh::endpoint_info::EndpointInfo;
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use tokio::sync::mpsc::UnboundedSender;

/// A computer sharing its terminals, seen on the LAN.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanPeer {
    pub id: String,
    /// The name it announced (its computer name), else the start of its id.
    pub name: String,
    pub addr: EndpointAddr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LanEvent {
    Found(LanPeer),
    Gone(String),
}

/// What a discovered endpoint is called and how to reach it.
pub fn peer_from_info(info: &EndpointInfo) -> LanPeer {
    let id = info.endpoint_id.to_string();
    let name = info.user_data().map(|u| u.to_string()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| id.chars().take(8).collect());
    LanPeer { id, name, addr: info.to_endpoint_addr() }
}

/// Looks for inalterms on the LAN until the returned future is dropped, telling `tx` about each (the endpoint ids in
/// `skip`, this computer's own, are left out). `me` is the id this listener uses on the network.
pub async fn browse(me: EndpointId, skip: Vec<String>, tx: UnboundedSender<LanEvent>) -> anyhow::Result<()> {
    let lookup = MdnsAddressLookup::builder().service_name(crate::LAN_SERVICE).advertise(false).build(me)?;
    let mut events = lookup.subscribe().await;
    while let Some(event) = events.next().await {
        let out = match event {
            DiscoveryEvent::Discovered { endpoint_info, .. } => {
                let peer = peer_from_info(&endpoint_info);
                if skip.contains(&peer.id) {
                    continue;
                }
                LanEvent::Found(peer)
            }
            DiscoveryEvent::Expired { endpoint_id } => LanEvent::Gone(endpoint_id.to_string()),
            _ => continue,
        };
        if tx.send(out).is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_is_named_by_its_announcement_or_its_id() {
        let id = iroh::SecretKey::from_bytes(&[1; 32]).public();
        let named = EndpointInfo::new(id).with_user_data(Some("Office PC".parse().unwrap()));
        let peer = peer_from_info(&named);
        assert_eq!(peer.name, "Office PC");
        assert_eq!(peer.addr.id, id);
        let bare = peer_from_info(&EndpointInfo::new(id));
        assert_eq!(bare.name, id.to_string().chars().take(8).collect::<String>());
    }
}
