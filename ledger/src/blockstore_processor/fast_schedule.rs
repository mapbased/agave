//! Fast entry scheduling extension for non-consensus replay (skips redundant Ed25519 signature checks).
//!
//! Isolated in a standalone file to keep modifications to upstream `blockstore_processor.rs` minimal.

use super::*;

pub fn schedule_entries(
    bank: &BankWithScheduler,
    entries: Vec<EntryView<Bytes>>,
    starting_index: &mut usize,
) -> result::Result<(), BlockstoreProcessorError> {
    let validate_and_hash_transaction = {
        let bank = bank.clone_with_scheduler();
        move |unsanitized: UnsanitizedTransactionView<Bytes>| {
            bank.verify_transaction(unsanitized, TransactionVerificationMode::HashOnly)
        }
    };

    let num_txs = entries.iter().map(|entry| entry.transactions.len()).sum();
    let entry::ValidatedHashedTransactions {
        entries,
        unverified_signatures: _,
    } = entry::validate_and_hash_transactions(
        entries,
        num_txs,
        transaction_hash_verify_thread_pool(),
        validate_and_hash_transaction,
    )?;
    // unverified_signatures.verify()?; // SKIPPED for fast replay

    let mut entry_starting_index: usize = *starting_index;
    let replay_entries: Vec<_> = entries
        .into_iter()
        .map(|entry| {
            let cur_starting_index = entry_starting_index;
            if let EntryType::Transactions(ref transactions) = entry {
                entry_starting_index = entry_starting_index.saturating_add(transactions.len());
            }
            ReplayEntry {
                entry,
                starting_index: cur_starting_index,
            }
        })
        .collect();
    *starting_index = entry_starting_index;

    if let Some(hash) = super::schedule_entries(bank, replay_entries.into_iter().map(Ok))? {
        bank.register_tick(&hash);
    }
    Ok(())
}
