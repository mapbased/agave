//! Reed-Solomon shred recovery helper exposed for external crates.
//!
//! Isolated in a standalone file to keep modifications to upstream `shred.rs` minimal.

use super::{Error, Shred, merkle};

/// Recover shreds from an erasure batch using Reed-Solomon coding.
/// Exposes `merkle::rebuild_erasure_batch` for external crates.
pub fn recover(
    shreds: Vec<Shred>,
) -> Result<Box<dyn Iterator<Item = Result<Shred, Error>>>, Error> {
    let batch = merkle::rebuild_erasure_batch(shreds, false)?;
    Ok(Box::new(batch.into_recovered().map(Ok)))
}
