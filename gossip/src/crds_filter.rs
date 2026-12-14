use crate::{crds_data::CrdsData, crds_value::CrdsValue};
pub use crate::minimal_mode::{
    GOSSIP_MINIMAL_MODE, is_gossip_minimal_mode, set_gossip_minimal_mode,
    should_pre_drop_gossip_packet,
};

/// Returns false if the CRDS value should be discarded.
#[inline]
#[must_use]
pub(crate) fn should_retain_crds_value(value: &CrdsValue) -> bool {
    if crate::minimal_mode::is_gossip_minimal_mode() {
        return matches!(value.data(), CrdsData::ContactInfo(_));
    }
    match value.data() {
        // All nodes can send ContactInfo
        CrdsData::ContactInfo(_) => true,
        // Unstaked nodes can still serve snapshots.
        CrdsData::SnapshotHashes(_) => true,
        // Fully deprecated messages
        CrdsData::AccountsHashes(_) | CrdsData::Vote(_) => false,
        CrdsData::LegacyContactInfo(_) => false,
        CrdsData::LegacySnapshotHashes(_) => false,
        CrdsData::LegacyVersion(_) => false,
        CrdsData::LowestSlot(_) => false,
        CrdsData::EpochSlots(_) => false,
        CrdsData::NodeInstance(_) => false,
        CrdsData::DuplicateShred(_) => false,
        CrdsData::RestartHeaviestFork(_) | CrdsData::RestartLastVotedForkSlots(_) => false,
        CrdsData::Version(_) => false,
    }
}
