//! Gossip minimal mode for lightweight non-consensus nodes (e.g. runner / deshred).
//!
//! Isolated in a standalone file to keep modifications to upstream `gossip` files minimal.

use std::sync::atomic::{AtomicBool, Ordering};

/// 极简模式开关：当开启时（如 runner/deshred 等非共识轻量节点），
/// 在验签前直接丢弃所有 Vote、EpochSlots、DuplicateShred 等共识消息，
/// 仅保留 ContactInfo，避免海量无用消息触发 Ed25519 验签占用大量 CPU。
pub static GOSSIP_MINIMAL_MODE: AtomicBool = AtomicBool::new(false);

#[inline]
pub fn set_gossip_minimal_mode(enabled: bool) {
    GOSSIP_MINIMAL_MODE.store(enabled, Ordering::Relaxed);
}

#[inline]
pub fn is_gossip_minimal_mode() -> bool {
    GOSSIP_MINIMAL_MODE.load(Ordering::Relaxed)
}

/// Helper to check whether an incoming raw packet should be pre-dropped in minimal mode
/// before expensive deserialization, transaction parsing, and SHA256 computations.
///
/// In minimal mode (e.g. runner/deshred non-consensus nodes), we only need
/// PullResponse (tag 1) to discover peers and PongMessage (tag 5) / PingMessage (tag 4) for liveness.
/// Tag 0 (PullRequest), Tag 2 (PushMessage, 95%+ of gossip traffic), and Tag 3 (PruneMessage)
/// are dropped in 1 instruction.
#[inline]
pub fn should_pre_drop_gossip_packet(data: &[u8]) -> bool {
    if is_gossip_minimal_mode() {
        if data.len() < 4 {
            return true;
        }
        let tag = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        return tag == 0 || tag == 2 || tag == 3;
    }
    false
}

/// Returns `1` in minimal mode, or `default` otherwise.
#[inline]
pub(crate) fn thread_count(default: usize) -> usize {
    if is_gossip_minimal_mode() {
        1
    } else {
        default
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_pre_drop_gossip_packet() {
        set_gossip_minimal_mode(true);

        // Tag 0: PullRequest -> drop
        let pull_request_bytes = 0u32.to_le_bytes();
        assert!(should_pre_drop_gossip_packet(&pull_request_bytes));

        // Tag 2: PushMessage -> drop
        let push_msg_bytes = 2u32.to_le_bytes();
        assert!(should_pre_drop_gossip_packet(&push_msg_bytes));

        // Tag 3: PruneMessage -> drop
        let prune_msg_bytes = 3u32.to_le_bytes();
        assert!(should_pre_drop_gossip_packet(&prune_msg_bytes));

        // Short packet (< 4 bytes) -> drop
        assert!(should_pre_drop_gossip_packet(&[2, 0]));

        // Tag 1: PullResponse -> keep
        let pull_resp_bytes = 1u32.to_le_bytes();
        assert!(!should_pre_drop_gossip_packet(&pull_resp_bytes));

        // Tag 4: PingMessage -> keep
        let ping_bytes = 4u32.to_le_bytes();
        assert!(!should_pre_drop_gossip_packet(&ping_bytes));

        // Tag 5: PongMessage -> keep
        let pong_bytes = 5u32.to_le_bytes();
        assert!(!should_pre_drop_gossip_packet(&pong_bytes));

        // When minimal mode is disabled, never pre-drop
        set_gossip_minimal_mode(false);
        assert!(!should_pre_drop_gossip_packet(&push_msg_bytes));
        assert!(!should_pre_drop_gossip_packet(&pull_request_bytes));
        assert!(!should_pre_drop_gossip_packet(&prune_msg_bytes));
    }
}
