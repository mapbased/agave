//! In-memory AccountsDb & ring-buffer SlotCache/GlobalLocator extensions.
//!
//! Isolated in a standalone file to keep modifications to upstream `accounts_db.rs` minimal.

use {
    super::{AccountLoadResult, AccountsAddRootTiming, AccountsDb, PopulateReadCache},
    crate::{
        ancestors::Ancestors,
        bank_id::BankId,
        is_zero_lamport::IsZeroLamport as _,
        storable_accounts::StorableAccounts,
    },
    log::{debug, warn},
    solana_account::{AccountSharedData, ReadableAccount},
    solana_accounts_in_memory::{
        locator::{AccountBitset, LOCATOR_BITSET_SIZE},
        slot_cache::{AccountBag, SLOT_ACTIVE, SLOT_CLAIMING, SLOT_FREE, SLOT_FROZEN, SLOT_ROOTED, SlotCache},
    },
    solana_clock::Slot,
    solana_pubkey::Pubkey,
    std::{
        cell::RefCell,
        mem,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    },
};

thread_local! {
    /// Reusable per-thread batch buffer for MEV notifications. Taken out
    /// (retaining capacity), filled, and put back each `store_accounts_unfrozen`
    /// call -> no heap alloc per call.
    static MEV_BATCH_BUF: RefCell<
        Vec<(Pubkey, Pubkey, Arc<AccountSharedData>, u64)>,
    > = const { RefCell::new(Vec::new()) };
}

impl AccountsDb {
    // ═══════════════════════════════════════════════════════════════════════
    //  Helper methods for the ring-buffer SlotCache / GlobalLocator system
    // ═══════════════════════════════════════════════════════════════════════

    /// Scan the bitset for the best (highest) ancestor slot that holds this account.
    /// Returns `(slot, Arc<AccountSharedData>)` if found.
    ///
    /// O(1) per set bit via [`iter_set_bits_backward`]: positions are visited in decreasing
    /// slot order (current_slot first, then ancestors), so the first valid match is the
    /// highest ancestor. Invalid candidates (wrong slot / not ancestor-or-rooted / bag
    /// missing) are simply skipped.
    fn find_in_caches(
        &self,
        bitset: &AccountBitset,
        account_index: u32,
        ancestors: &Ancestors,
        current_slot: Slot,
    ) -> Option<(Slot, Arc<AccountSharedData>)> {
        // If an older slot from a previous ring wraparound (age >= LOCATOR_BITSET_SIZE,
        // e.g. when the slot at current_slot - 64 was skipped) is still resident in the ring,
        // `iter_set_bits_backward` visits its ring position *before* fresher slots in
        // `[current_slot - 63 ..= current_slot]`. Never early-return a wraparound-old slot;
        // track the highest such candidate and only fall back to it if no within-window slot matches.
        let mut best_older: Option<(Slot, Arc<AccountSharedData>)> = None;
        for pos in solana_accounts_in_memory::locator::iter_set_bits_backward(
            bitset.load_bits(Ordering::Acquire),
            current_slot,
        ) {
            let cache = &self.locator.slot_caches[pos];
            let state = cache.state.load(Ordering::Acquire);
            let slot = cache.slot.load(Ordering::Acquire);

            // Only consider slots that are occupied (not SLOT_FREE) and <= current_slot.
            // Note: SLOT_CLAIMING MUST remain readable while background_flusher_loop is flushing
            // a rooted slot to the ART-tree (matching `SlotCache::is_rooted()`), otherwise
            // concurrent readers see a gap before the account lands in the ART-tree.
            if state != SLOT_FREE
                && slot <= current_slot
                && cache.slot.load(Ordering::Acquire) == slot
            {
                let is_rooted = cache.is_rooted();
                if ancestors.contains_key(&slot) || is_rooted {
                    if let Some(arc_acc) =
                        cache.with_bag(account_index, |bag| Arc::clone(&bag.account))
                    {
                        if current_slot - slot < LOCATOR_BITSET_SIZE as u64 {
                            // Within the 64-slot ring window, backward scan order is strictly
                            // decreasing in slot number, so the first match is guaranteed highest.
                            return Some((slot, arc_acc));
                        }
                        if best_older.as_ref().is_none_or(|(best_slot, _)| slot > *best_slot) {
                            best_older = Some((slot, arc_acc));
                        }
                    }
                }
            }
        }
        best_older
    }

    pub fn prefetch(&self, pubkey: &Pubkey, slot: Slot) {
        if self.locator.map.contains_key(pubkey) {
            return;
        }
        self.load_fromdb(pubkey, slot, PopulateReadCache::True);
    }

    fn load_fromdb(
        &self,
        pubkey: &Pubkey,
        current_slot: Slot,
        populate_read_cache: PopulateReadCache,
    ) -> Option<(AccountSharedData, Slot)> {
        let account = self.in_memory_db.load_pubkey(pubkey)?;

        let account_shared_data = AccountSharedData::from(account);

        if populate_read_cache == PopulateReadCache::True {
            // Cache ART-tree result into current slot if the slot cache is active
            let cache_index = (current_slot % (LOCATOR_BITSET_SIZE as u64)) as usize;
            let cache = &self.locator.slot_caches[cache_index];
            if cache.slot.load(Ordering::Acquire) == current_slot {
                let ebr = self.in_memory_db.ebr.enter();
                let account_index = self.in_memory_db.get_or_register_id(pubkey, &ebr);
                let arc_bitset = self.locator.get_or_insert_bitset(pubkey, account_index);
                let arc_account = Arc::new(account_shared_data.clone());
                if cache.try_cache(
                    account_index,
                    AccountBag {
                        account: arc_account,
                        is_modified: AtomicBool::new(false),
                        bitset: Arc::clone(&arc_bitset),
                    },
                    current_slot,
                ) {
                    arc_bitset.set_bit(current_slot, Ordering::AcqRel);
                }
            }
        }

        Some((account_shared_data, 0))
    }

    pub(super) fn in_memory_do_load(
        &self,
        ancestors: &Ancestors,
        pubkey: &Pubkey,
        populate_read_cache: PopulateReadCache,
        load_filter: impl FnOnce(u64, &Pubkey, usize) -> bool,
    ) -> AccountLoadResult {
        let current_slot = ancestors.max_slot();

        // 1. Try Locator → SlotCache path
        if let Some((arc_bitset, account_index)) = self.locator.get_with_index(pubkey) {
            // find_in_caches: scan bitset for the best (highest) ancestor slot that has this account
            if let Some((found_slot, arc_account)) =
                self.find_in_caches(&arc_bitset, account_index, ancestors, current_slot)
            {
                if populate_read_cache == PopulateReadCache::True {
                    // ★ Read-cache penetration: cache into current slot (Arc::clone, zero-copy)
                    let cache_index = (current_slot % (LOCATOR_BITSET_SIZE as u64)) as usize;
                    let cache = &self.locator.slot_caches[cache_index];
                    if cache.slot.load(Ordering::Acquire) == current_slot {
                        if cache.try_cache(
                            account_index,
                            AccountBag {
                                account: Arc::clone(&arc_account),
                                is_modified: AtomicBool::new(false),
                                bitset: Arc::clone(&arc_bitset),
                            },
                            current_slot,
                        ) {
                            // Set locator bit for current slot (may already be set if written)
                            arc_bitset.set_bit(current_slot, Ordering::AcqRel);
                        }
                    }
                }

                self.load_account_stats
                    .num_loaded_from_write_cache
                    .fetch_add(1, Ordering::Relaxed);
                if arc_account.is_zero_lamport() {
                    return AccountLoadResult::NotFound;
                }
                if !load_filter(
                    arc_account.lamports(),
                    arc_account.owner(),
                    arc_account.data().len(),
                ) {
                    return AccountLoadResult::FilteredOut;
                }

                return AccountLoadResult::Loaded {
                    account: (*arc_account).clone(),
                    slot: found_slot,
                };
            }
        }

        // 2. Fallback to ART-tree
        let Some((account, slot)) = self.load_fromdb(pubkey, current_slot, populate_read_cache)
        else {
            return AccountLoadResult::NotFound;
        };
        if account.is_zero_lamport() {
            return AccountLoadResult::NotFound;
        }
        if !load_filter(account.lamports(), account.owner(), account.data().len()) {
            return AccountLoadResult::FilteredOut;
        }

        AccountLoadResult::Loaded { account, slot }
    }

    pub fn mark_slot_frozen(&self, slot: Slot) {
        let cache: &SlotCache =
            &self.locator.slot_caches[(slot % (LOCATOR_BITSET_SIZE as u64)) as usize];
        if cache.slot.load(Ordering::Acquire) == slot {
            cache.mark_frozen();
        }
    }

    /// Load the latest non-zero-lamport account written in `slot` from the ring-buffer `SlotCache`.
    /// Used by `Bank::send_written_accounts_current_versions()` at freeze time to compute deferred
    /// AccountsLtHash updates (since writes go to `SlotCache` rather than `AccountsDb::accounts_cache`).
    pub fn load_written_account_for_slot(
        &self,
        slot: Slot,
        pubkey: &Pubkey,
    ) -> Option<AccountSharedData> {
        let cache_index = (slot % (LOCATOR_BITSET_SIZE as u64)) as usize;
        let cache = &self.locator.slot_caches[cache_index];
        if cache.state.load(Ordering::Acquire) == SLOT_FREE
            || cache.slot.load(Ordering::Acquire) != slot
        {
            return None;
        }
        let (_, account_index) = self.locator.get_with_index(pubkey)?;
        cache.with_bag(account_index, |bag| {
            (bag.account.lamports() != 0).then(|| (*bag.account).clone())
        })?
    }

    pub(super) fn in_memory_get_pubkey_account_for_slot(
        &self,
        slot: Slot,
        _bank_id: BankId,
    ) -> Vec<(Pubkey, AccountSharedData)> {
        let cache_index = (slot % (LOCATOR_BITSET_SIZE as u64)) as usize;
        let cache = &self.locator.slot_caches[cache_index];

        if cache.slot.load(Ordering::Acquire) == slot {
            let mut result = Vec::new();
            cache.for_each_bag(|bag| {
                // Only return accounts that were actually written in this slot.
                // Read-cached accounts (is_modified == false, inserted by do_load's
                // cache penetration) must be excluded — otherwise
                // calculate_delta_lt_hash treats them as modifications and
                // produces an incorrect bank hash.
                if !bag.is_modified.load(Ordering::Acquire) {
                    return;
                }
                let account_index = bag.bitset.account_index;
                if let Some(pubkey) = self.in_memory_db.pubkey_registry.get_pubkey(account_index) {
                    result.push((pubkey, (*bag.account).clone()));
                }
            });
            result
        } else {
            vec![]
        }
    }

    pub(super) fn in_memory_store_accounts_unfrozen<'a>(
        &self,
        accounts: impl StorableAccounts<'a>,
        _bank_id: BankId,
        ancestors: &Ancestors,
    ) {
        if accounts.is_empty() {
            return;
        }

        let target_slot = accounts.target_slot();
        let cache_index = (target_slot % (LOCATOR_BITSET_SIZE as u64)) as usize;
        let cache: &SlotCache = &self.locator.slot_caches[cache_index];

        // ── Acquire the ring-buffer slot (with deferred write-out if needed) ──

        let mut current_slot = cache.slot.load(Ordering::Acquire);
        let mut current_state = cache.state.load(Ordering::Acquire);

        while current_slot != target_slot || current_state != SLOT_ACTIVE {
            match cache.state.compare_exchange(
                SLOT_FREE,
                SLOT_CLAIMING,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    cache.slot.store(target_slot, Ordering::Release);
                    cache.state.store(SLOT_ACTIVE, Ordering::Release);
                    break;
                }
                Err(state) => {
                    if state == SLOT_ROOTED {
                        // Background thread is supposed to flush this, but we hit the watermark wall!
                        // Back-pressure: we claim it and flush it ourselves.
                        if cache
                            .state
                            .compare_exchange(
                                SLOT_ROOTED,
                                SLOT_CLAIMING,
                                Ordering::AcqRel,
                                Ordering::Acquire,
                            )
                            .is_ok()
                        {
                            let flushed_slot = cache.slot.load(Ordering::Acquire);
                            if flushed_slot != 0 {
                                let _guard = self.locator.flush_lock.lock().unwrap();
                                self.locator.flush_slot(flushed_slot, cache);
                            }
                            cache.clear_for_reuse(&self.locator);
                            cache.slot.store(target_slot, Ordering::Release);
                            cache.state.store(SLOT_ACTIVE, Ordering::Release);
                            break;
                        }
                    } else if state == SLOT_CLAIMING {
                        // Another thread or flusher is currently operating on this slot.
                        // Yield to prevent tight spin-wait contention.
                        std::thread::yield_now();
                    } else if state == SLOT_ACTIVE || state == SLOT_FROZEN {
                        if current_slot == target_slot {
                            break;
                        }

                        if current_slot < target_slot
                            && current_slot != 0
                            && !ancestors.contains_key(&current_slot)
                        {
                            // Dead fork slot that was never rooted and is not on our ancestor path.
                            // Reclaim it directly.
                            if cache
                                .state
                                .compare_exchange(
                                    state,
                                    SLOT_CLAIMING,
                                    Ordering::AcqRel,
                                    Ordering::Acquire,
                                )
                                .is_ok()
                            {
                                let reclaim_slot = cache.slot.load(Ordering::Acquire);
                                if reclaim_slot < target_slot
                                    && reclaim_slot != 0
                                    && !ancestors.contains_key(&reclaim_slot)
                                {
                                    let mut discarded_accounts = Vec::new();
                                    cache.for_each_bag(|bag| {
                                        if bag.is_modified.load(Ordering::Acquire) {
                                            discarded_accounts.push(bag.bitset.account_index);
                                        }
                                        bag.bitset.clear_bit(reclaim_slot, Ordering::AcqRel);
                                    });

                                    let modified_cnt = discarded_accounts.len();
                                    cache.clear_for_reuse(&self.locator);
                                    cache.slot.store(target_slot, Ordering::Release);
                                    cache.state.store(SLOT_ACTIVE, Ordering::Release);
                                    // Notify plugins & record/log AFTER releasing SLOT_CLAIMING so sibling scheduler threads do not spin
                                    if !discarded_accounts.is_empty() {
                                        if let Some(notifier) =
                                            solana_accounts_in_memory::mev_notifier::get()
                                        {
                                            notifier
                                                .on_slot_discarded(reclaim_slot, &discarded_accounts);
                                        }
                                    }
                                    solana_accounts_in_memory::mev_notifier::record_discarded_slot(
                                        reclaim_slot,
                                        target_slot,
                                        "ring_reclaim",
                                        modified_cnt,
                                    );
                                    break;
                                } else {
                                    cache.state.store(state, Ordering::Release);
                                    std::thread::yield_now();
                                }
                            }
                        } else {
                            // Slot belongs to an active ancestor waiting to be rooted.
                            // Ring buffer is full; yield CPU to let root/flusher advance.
                            std::thread::yield_now();
                        }
                    } else {
                        panic!("unexpected slot state: {}", state);
                    }
                }
            }

            current_slot = cache.slot.load(Ordering::Acquire);
            current_state = cache.state.load(Ordering::Acquire);
        }

        self.locator
            .highest_active_slot
            .fetch_max(target_slot, Ordering::Release);

        // ── Store each account into the SlotCache ──
        let ebr = self.in_memory_db.ebr.enter();
        // Reusable batch buffer (thread_local pool) - avoids a heap alloc per
        // store call. Taken out (retaining capacity from the previous call),
        // filled, then put back. Each tuple holds an `Arc<AccountSharedData>`
        // moved in (the SlotCache already holds its own clone) -> zero extra
        // clones / data copies.
        let mut mev_batch: Vec<(Pubkey, Pubkey, Arc<AccountSharedData>, u64)> =
            MEV_BATCH_BUF.with(|cell| mem::take(&mut *cell.borrow_mut()));
        for i in 0..accounts.len() {
            accounts.account(i, |account| {
                // Capture pubkey and owner before take_account() moves the data out.
                let pubkey = *account.pubkey();
                let owner = *account.owner();
                let account_index = self.in_memory_db.get_or_register_id(&pubkey, &ebr);
                let bitset = self.locator.get_or_insert_bitset(&pubkey, account_index);
                let arc_account = Arc::new(account.take_account());
                let written = cache.write(
                    account_index,
                    AccountBag {
                        account: Arc::clone(&arc_account),
                        is_modified: AtomicBool::new(true),
                        bitset: Arc::clone(&bitset),
                    },
                    target_slot,
                );
                if written {
                    bitset.set_bit(target_slot, Ordering::AcqRel);
                    // Defer the MEV notification to the single batched call below (skip Vote accounts).
                    const VOTE_PROGRAM_ID: Pubkey =
                        solana_pubkey::pubkey!("Vote111111111111111111111111111111111111111");
                    if owner != VOTE_PROGRAM_ID {
                        mev_batch.push((pubkey, owner, arc_account, account_index as u64));
                    }
                }
            });
        }

        // Single batched MEV notification (only if a notifier is installed).
        if !mev_batch.is_empty() {
            if let Some(notifier) = solana_accounts_in_memory::mev_notifier::get() {
                notifier.on_accounts_written(target_slot, &mev_batch);
            }
        }

        // Return the buffer to the pool (drops the Arcs, keeps capacity).
        mev_batch.clear();
        MEV_BATCH_BUF.with(|cell| *cell.borrow_mut() = mev_batch);
    }

    /// add_root Phase 1: Forward-scan from `slot` to clean up fork (non-rooted) slots.
    /// Stops when encountering a FREE slot or a ROOTED slot.
    fn cleanup_fork_slots(&self, slot: Slot) {
        for offset in 1..(LOCATOR_BITSET_SIZE as u64) {
            let Some(prev_slot_candidate) = slot.checked_sub(offset) else {
                break;
            };
            if prev_slot_candidate == 0 {
                break;
            }

            let prev_idx = (prev_slot_candidate % (LOCATOR_BITSET_SIZE as u64)) as usize;
            let prev_cache: &SlotCache = &self.locator.slot_caches[prev_idx];
            let prev_stored = prev_cache.slot.load(Ordering::Acquire);

            // Skip if the cache entry does not match this candidate slot
            if prev_stored != prev_slot_candidate {
                continue;
            }

            let prev_state = prev_cache.state.load(Ordering::Acquire);
            if prev_state >= SLOT_ROOTED || prev_state == SLOT_FREE {
                continue;
            }

            // Dead fork found: prev_state is SLOT_ACTIVE or SLOT_FROZEN
            if prev_cache
                .state
                .compare_exchange(
                    prev_state,
                    SLOT_CLAIMING,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                continue;
            }

            if prev_cache.slot.load(Ordering::Acquire) != prev_slot_candidate {
                prev_cache.state.store(prev_state, Ordering::Release);
                continue;
            }

            // Collect all modified accounts in this dead fork and clear locator bits
            let mut discarded_accounts = Vec::new();
            prev_cache.for_each_bag(|bag| {
                if bag.is_modified.load(Ordering::Acquire) {
                    discarded_accounts.push(bag.bitset.account_index);
                }
                bag.bitset.clear_bit(prev_slot_candidate, Ordering::AcqRel);
            });

            let modified_cnt = discarded_accounts.len();
            // Reset the cache entry to SLOT_FREE so it can be safely reused
            prev_cache.clear_for_reuse(&self.locator);
            prev_cache.slot.store(0, Ordering::Release);
            prev_cache.state.store(SLOT_FREE, Ordering::Release);

            // Notify plugins & record/log AFTER releasing SLOT_CLAIMING
            if !discarded_accounts.is_empty() {
                if let Some(notifier) = solana_accounts_in_memory::mev_notifier::get() {
                    notifier.on_slot_discarded(prev_slot_candidate, &discarded_accounts);
                }
            }
            solana_accounts_in_memory::mev_notifier::record_discarded_slot(
                prev_slot_candidate,
                slot,
                if prev_state == SLOT_FROZEN {
                    "add_root_cleanup(frozen)"
                } else {
                    "add_root_cleanup(active)"
                },
                modified_cnt,
            );
        }
    }

    pub fn add_root_slot(&self, slot: Slot) -> AccountsAddRootTiming {
        self.max_root.fetch_max(slot, Ordering::Relaxed);

        let cache = &self.locator.slot_caches[(slot % (LOCATOR_BITSET_SIZE as u64)) as usize];
        let cur_slot = cache.slot.load(Ordering::Acquire);
        let cur_state = cache.state.load(Ordering::Acquire);
        if cur_slot == slot && cur_state != SLOT_FREE {
            cache.state.store(SLOT_ROOTED, Ordering::Release);
            debug!("slot rooted :{}", slot);

            // Backward Coalescing — absorb predecessor write obligations.
            self.backward_coalesce(slot, cache);
        } else if cur_slot != 0 {
            warn!(
                "slot to root not found in ring cache expect {} found {}",
                slot, cur_slot
            );
        }

        self.cleanup_fork_slots(slot);

        AccountsAddRootTiming { cache_us: 0 }
    }

    /// Clear locator bits for all accounts in a slot's cache (without writing to ART-tree).
    /// Used for non-rooted slots (fork data or implicit purge).
    #[allow(dead_code)]
    fn clear_locator_bits(&self, slot: Slot, cache: &SlotCache) {
        cache.for_each_bag(|bag| {
            bag.bitset.clear_bit(slot, Ordering::AcqRel);
        });
    }

    /// Purge a single slot from the ring-buffer cache.
    /// Uses CAS to claim exclusive cleanup rights. Safe to call concurrently.
    #[allow(dead_code)]
    fn purge_slot_from_cache(&self, slot: Slot) {
        let idx = (slot % (LOCATOR_BITSET_SIZE as u64)) as usize;
        let cache = &self.locator.slot_caches[idx];

        // CAS: slot → u64::MAX to claim exclusive cleanup
        if cache
            .slot
            .compare_exchange(slot, u64::MAX, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return; // Another thread already cleaned, or slot was overwritten
        }

        // Clear locator bits (don't write to ART-tree — fork data is discarded)
        self.clear_locator_bits(slot, cache);
        cache.clear_for_reuse(&self.locator);
        cache.state.store(SLOT_FREE, Ordering::Release);
        cache.slot.store(0, Ordering::Release);
    }

    /// add_root Phase 2: Backward Coalescing.
    /// For each account in the current slot, find its nearest predecessor via
    /// `scan_bitset_backward`. If the predecessor has `is_modified == true`,
    /// absorb its write obligation (set predecessor to false, inherit if needed).
    fn backward_coalesce(&self, slot: Slot, cache: &SlotCache) {
        // 2. Absorb write obligations from the nearest ROOTED predecessor
        cache.for_each_bag(|bag| {
            let account_index = bag.bitset.account_index;
            if let Some(prev_slot) = self.locator.scan_bitset_backward(&bag.bitset, slot) {
                let prev_cache = &self.locator.slot_caches
                    [(prev_slot % (LOCATOR_BITSET_SIZE as u64)) as usize];
                if prev_cache.slot.load(Ordering::Acquire) == prev_slot
                    && prev_cache.state.load(Ordering::Acquire) == SLOT_ROOTED
                {
                    prev_cache.with_bag(account_index, |prev_bag| {
                        if prev_bag.is_modified.load(Ordering::Acquire) {
                            // Absorb predecessor's write obligation
                            prev_bag.is_modified.store(false, Ordering::Release);
                            // todo drop pre_bag to release more memory
                            if !bag.is_modified.load(Ordering::Acquire) {
                                // Current slot didn't modify this account — inherit the obligation
                                bag.is_modified.store(true, Ordering::Release);
                            }
                        }
                    });
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_in_memory_slot_claiming_wraparound_and_load_written() {
        let db = AccountsDb::default_for_tests();
        let owner = Pubkey::new_unique();
        let key_a = Pubkey::new_unique();
        let key_closed = Pubkey::new_unique();

        // Store initial version at slot 0 and root it
        let acc0 = AccountSharedData::new_with_data(100, vec![1], &owner);
        let anc0 = Ancestors::from(vec![0]);
        db.store_accounts_unfrozen((0, &[(&key_a, &acc0)][..]), BankId::new(0), &anc0);
        db.add_root_slot(0);

        // Store newer version at slot 32 and root it
        let acc32 = AccountSharedData::new_with_data(200, vec![2], &owner);
        let acc_zero = AccountSharedData::new_with_data(0, vec![], &owner);
        let anc32 = Ancestors::from(vec![0, 32]);
        db.store_accounts_unfrozen(
            (32, &[(&key_a, &acc32), (&key_closed, &acc_zero)][..]),
            BankId::new(32),
            &anc32,
        );

        // Verify load_written_account_for_slot returns non-zero account and filters closed (0 lamports)
        assert_eq!(
            db.load_written_account_for_slot(32, &key_a).map(|a| a.lamports()),
            Some(200)
        );
        assert_eq!(db.load_written_account_for_slot(32, &key_closed), None);

        db.add_root_slot(32);

        // 1. Wraparound + skipped slot 64: reading at slot 66 must return slot 32 (200), not stale slot 0 (100)
        let anc66 = Ancestors::from(vec![0, 32, 66]);
        let loaded = db
            .load(&anc66, &key_a, PopulateReadCache::False, None::<fn(_, &_, _) -> _>)
            .into_option();
        assert_eq!(loaded.map(|(a, s)| (a.lamports(), s)), Some((200, 32)));

        // 2. Concurrent flusher SLOT_CLAIMING: rooted slot 32 must stay readable while in SLOT_CLAIMING
        let cache32 = &db.locator.slot_caches[32 % LOCATOR_BITSET_SIZE];
        assert_eq!(cache32.state.load(Ordering::Acquire), SLOT_ROOTED);
        cache32.state.store(SLOT_CLAIMING, Ordering::Release);
        let loaded_during_flush = db
            .load(&anc66, &key_a, PopulateReadCache::False, None::<fn(_, &_, _) -> _>)
            .into_option();
        assert_eq!(
            loaded_during_flush.map(|(a, s)| (a.lamports(), s)),
            Some((200, 32))
        );
        cache32.state.store(SLOT_ROOTED, Ordering::Release);
    }
}
