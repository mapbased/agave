//! Extension restoring `ClusterInfo::set_gossip_socket` removed when upstream dropped multihoming.
//!
//! Isolated in a standalone file to keep modifications to upstream `cluster_info.rs` minimal.

use super::*;

impl ClusterInfo {
    pub fn set_gossip_socket(&self, gossip_addr: SocketAddr) -> Result<(), ContactInfoError> {
        self.my_contact_info.write().set_gossip(gossip_addr)?;
        self.refresh_my_gossip_contact_info();
        Ok(())
    }
}
