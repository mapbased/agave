//! 交易模拟自定义账户覆盖扩展 (Simulation Custom Account Overrides Extension)
//!
//! 独立文件承载：允许在不提交更改至工作银行的前提下，注入/覆盖特定账户状态。
//! 避免在 bank.rs 中修改已有代码，消除后续 Agave 代码合并冲突。

use super::*;
use log::debug;

impl Bank {
    /// 执行交易模拟并应用自定义账户覆盖（零修改提交至工作银行）。
    ///
    /// 注意：与面向 RPC 转发场景的 `simulate_transaction_unchecked`（扣除 `MAX_TRANSACTION_FORWARDING_DELAY = 6`，
    /// 导致仅支持 `age <= 144`）不同，本地 MEV 模拟直接以链上共识窗口 `self.max_processing_age()` (`150`，
    /// 覆盖 `RecentBlockhashes` 全部 `0..=149` 偏移及 1 slot 异步宽限) 校验 blockhash 有效期。
    pub fn simulate_transaction_unchecked_with_overrides(
        &self,
        transaction: &impl TransactionWithMeta,
        enable_cpi_recording: bool,
        custom_overrides: AccountOverrides,
    ) -> TransactionSimulationResult {
        self.simulate_transaction_unchecked_with_overrides_and_max_age(
            transaction,
            enable_cpi_recording,
            custom_overrides,
            self.max_processing_age(),
        )
    }

    /// 执行交易模拟并显式指定 blockhash 最大允许年龄 `max_age`（零修改提交至工作银行）
    pub fn simulate_transaction_unchecked_with_overrides_and_max_age(
        &self,
        transaction: &impl TransactionWithMeta,
        enable_cpi_recording: bool,
        custom_overrides: AccountOverrides,
        max_age: usize,
    ) -> TransactionSimulationResult {
        let account_keys = transaction.account_keys();
        let number_of_accounts = account_keys.len();

        let mut account_overrides = self.get_account_overrides_for_simulation(&account_keys);

        // 合并用户自定义注入的覆盖账户
        for (pubkey, account) in custom_overrides.iter() {
            account_overrides.set_account(pubkey, Some(account.clone()));
        }

        let batch = self.prepare_unlocked_batch_from_single_tx(transaction);
        let mut timings = ExecuteTimings::default();

        let LoadAndExecuteTransactionsOutput {
            mut processing_results,
            balance_collector,
            ..
        } = self.load_and_execute_transactions(
            &batch,
            max_age,
            &mut timings,
            &mut TransactionErrorMetrics::default(),
            TransactionProcessingConfig {
                account_overrides: Some(&account_overrides),
                log_messages_bytes_limit: None,
                limit_to_load_programs: true,
                recording_config: ExecutionRecordingConfig {
                    enable_cpi_recording,
                    enable_log_recording: true,
                    enable_return_data_recording: true,
                    enable_transaction_balance_recording: true,
                },
                drop_on_failure: false,
                all_or_nothing: false,
                strict_nonce_size_check: true,
                drop_noop_transactions: true,
                drop_bail_out_transactions: true,
            },
        );

        debug!("simulate_transaction_with_overrides: {timings:?}");

        let processing_result = processing_results
            .pop()
            .unwrap_or(Err(TransactionError::InvalidProgramForExecution));
        let (
            post_simulation_accounts,
            result,
            fee,
            logs,
            return_data,
            inner_instructions,
            units_consumed,
            loaded_accounts_data_size,
        ) = match processing_result {
            Ok(processed_tx) => {
                let executed_units = processed_tx.executed_units();
                let loaded_accounts_data_size = processed_tx.loaded_accounts_data_size();

                match processed_tx {
                    ProcessedTransaction::Executed(executed_tx) => {
                        let details = executed_tx.execution_details;
                        let post_simulation_accounts = executed_tx
                            .loaded_transaction
                            .accounts
                            .into_iter()
                            .take(number_of_accounts)
                            .collect::<Vec<_>>();
                        (
                            post_simulation_accounts,
                            details.status,
                            Some(executed_tx.loaded_transaction.fee_details.total_fee()),
                            details.log_messages,
                            details.return_data,
                            details.inner_instructions,
                            executed_units,
                            loaded_accounts_data_size,
                        )
                    }
                    ProcessedTransaction::FeesOnly(fees_only_tx) => (
                        vec![],
                        Err(fees_only_tx.load_error),
                        Some(fees_only_tx.fee_details.total_fee()),
                        None,
                        None,
                        None,
                        executed_units,
                        loaded_accounts_data_size,
                    ),
                    ProcessedTransaction::NoOp(no_op_tx) => (
                        vec![],
                        Err(no_op_tx.validation_error),
                        None,
                        None,
                        None,
                        None,
                        executed_units,
                        loaded_accounts_data_size,
                    ),
                }
            }
            Err(error) => (vec![], Err(error), None, None, None, None, 0, 0),
        };
        let logs = logs.unwrap_or_default();

        let (pre_balances, post_balances, pre_token_balances, post_token_balances) =
            match balance_collector {
                Some(balance_collector) => {
                    let (mut native_pre, mut native_post, mut token_pre, mut token_post) =
                        balance_collector.into_vecs();

                    (
                        native_pre.pop(),
                        native_post.pop(),
                        token_pre.pop(),
                        token_post.pop(),
                    )
                }
                None => (None, None, None, None),
            };

        TransactionSimulationResult {
            result,
            logs,
            post_simulation_accounts,
            units_consumed,
            loaded_accounts_data_size,
            return_data,
            inner_instructions,
            fee,
            pre_balances,
            post_balances,
            pre_token_balances,
            post_token_balances,
        }
    }

    /// Lightweight zero-log, zero-balance-recording, zero-account-clone preflight simulation
    /// against `self.max_processing_age()` (`150`), returning `(status, executed_units)`.
    pub fn simulate_transaction_fast_preflight(
        &self,
        transaction: &impl TransactionWithMeta,
    ) -> (Result<()>, u64) {
        let account_keys = transaction.account_keys();
        let account_overrides = self.get_account_overrides_for_simulation(&account_keys);
        let batch = self.prepare_unlocked_batch_from_single_tx(transaction);
        let mut timings = ExecuteTimings::default();

        let LoadAndExecuteTransactionsOutput {
            mut processing_results,
            ..
        } = self.load_and_execute_transactions(
            &batch,
            self.max_processing_age(),
            &mut timings,
            &mut TransactionErrorMetrics::default(),
            TransactionProcessingConfig {
                account_overrides: Some(&account_overrides),
                log_messages_bytes_limit: None,
                limit_to_load_programs: true,
                recording_config: ExecutionRecordingConfig {
                    enable_cpi_recording: false,
                    enable_log_recording: false,
                    enable_return_data_recording: false,
                    enable_transaction_balance_recording: false,
                },
                drop_on_failure: false,
                all_or_nothing: false,
                strict_nonce_size_check: true,
                drop_noop_transactions: true,
                drop_bail_out_transactions: true,
            },
        );

        let processing_result = processing_results
            .pop()
            .unwrap_or(Err(TransactionError::InvalidProgramForExecution));
        match processing_result {
            Ok(processed_tx) => {
                let executed_units = processed_tx.executed_units();
                match processed_tx {
                    ProcessedTransaction::Executed(executed_tx) => {
                        (executed_tx.execution_details.status, executed_units)
                    }
                    ProcessedTransaction::FeesOnly(f) => (Err(f.load_error), executed_units),
                    ProcessedTransaction::NoOp(n) => (Err(n.validation_error), executed_units),
                }
            }
            Err(e) => (Err(e), 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        agave_reserved_account_keys::ReservedAccountKeys,
        solana_message::SimpleAddressLoader,
        solana_runtime_transaction::runtime_transaction::RuntimeTransaction,
        solana_signer::Signer,
        solana_system_transaction as system_transaction,
        solana_transaction::{
            sanitized::{MessageHash, SanitizedTransaction},
            versioned::VersionedTransaction,
        },
    };

    fn make_sanitized_transfer(
        payer: &solana_keypair::Keypair,
        to: &Pubkey,
        blockhash: Hash,
    ) -> RuntimeTransaction<SanitizedTransaction> {
        let tx = system_transaction::transfer(payer, to, 1_000_000, blockhash);
        RuntimeTransaction::try_create(
            VersionedTransaction::from(tx),
            MessageHash::Compute,
            SimpleAddressLoader::Disabled,
            &ReservedAccountKeys::empty_key_set(),
        )
        .unwrap()
    }

    #[test]
    fn test_simulate_with_overrides_supports_blockhash_ages_up_to_max_processing_age() {
        let (genesis_config, _mint_keypair) = crate::bank::tests::create_genesis_config(1_000_000_000);
        let bank = Bank::new_for_tests(&genesis_config);
        let (bank, _bank_forks) = bank.wrap_with_bank_forks_for_tests();
        let payer = solana_keypair::Keypair::new();
        let recipient = Pubkey::new_unique();
        let make_payer_overrides = || {
            let mut ov = AccountOverrides::default();
            ov.set_account(
                &payer.pubkey(),
                Some(AccountSharedData::new(
                    1_000_000_000,
                    0,
                    &solana_sdk_ids::system_program::id(),
                )),
            );
            ov.set_account(
                &solana_sdk_ids::system_program::id(),
                Some(AccountSharedData::from(Account {
                    lamports: 1,
                    data: b"system_program".to_vec(),
                    owner: solana_sdk_ids::native_loader::id(),
                    executable: true,
                    rent_epoch: Epoch::MAX,
                })),
            );
            ov
        };
        let max_age = bank.max_processing_age();
        assert_eq!(max_age, MAX_PROCESSING_AGE);

        // Record genesis hash (will end up at age = max_age + 1 = 151) + 151 registered hashes
        let mut hashes = vec![bank.last_blockhash()];
        for _ in 0..=max_age {
            bank.register_unique_recent_blockhash_for_test();
            hashes.push(bank.last_blockhash());
        }
        let latest_idx = hashes.len() - 1;

        // Ages 145..=150 fail upstream simulate_transaction_unchecked (capped at 150 - 6 = 144),
        // but succeed under simulate_transaction_unchecked_with_overrides (max_age = 150).
        for age in [0usize, 144, 145, 148, 149, 150] {
            let bh = hashes[latest_idx - age];
            assert_eq!(bank.get_hash_age(&bh), Some(age as u64));
            let tx = make_sanitized_transfer(&payer, &recipient, bh);

            let sim_exact = bank.simulate_transaction_unchecked_with_overrides(
                &tx,
                false,
                make_payer_overrides(),
            );
            assert_eq!(
                sim_exact.result,
                Ok(()),
                "simulate_transaction_unchecked_with_overrides must accept blockhash age={age}"
            );

            if age > max_age.saturating_sub(MAX_TRANSACTION_FORWARDING_DELAY) {
                let sim_upstream = bank.simulate_transaction_unchecked(&tx, false);
                assert_eq!(
                    sim_upstream.result,
                    Err(TransactionError::BlockhashNotFound),
                    "upstream simulate_transaction_unchecked rejects age={age} (> 144)"
                );
            }
        }

        // Age 151 exceeds MAX_PROCESSING_AGE (150) and must still be rejected as expired.
        let expired_bh = hashes[latest_idx - (max_age + 1)];
        assert_eq!(bank.get_hash_age(&expired_bh), Some((max_age + 1) as u64));
        let expired_tx = make_sanitized_transfer(&payer, &recipient, expired_bh);
        let sim_expired = bank.simulate_transaction_unchecked_with_overrides(
            &expired_tx,
            false,
            make_payer_overrides(),
        );
        assert_eq!(sim_expired.result, Err(TransactionError::BlockhashNotFound));
    }

    #[test]
    fn test_deferred_accounts_lt_hash_matches_serial_recomputation() {
        let genesis_info = crate::genesis_utils::create_genesis_config_with_leader(
            100_000_000_000,
            &Pubkey::new_unique(),
            1_000_000,
        );
        let genesis_config = genesis_info.genesis_config;
        let mint_keypair = genesis_info.mint_keypair;
        let mut bank0 = Bank::new_for_tests(&genesis_config);
        bank0.set_fee_structure(&solana_fee_structure::FeeStructure {
            lamports_per_signature: 5000,
            ..solana_fee_structure::FeeStructure::default()
        });
        let (bank0, bank_forks) = bank0.wrap_with_bank_forks_for_tests();
        bank0.freeze();
        let pre_lt_hash = bank0.accounts_lt_hash.lock().unwrap().clone();

        let leader = *bank0.leader();
        let bank1 = Bank::new_from_parent_with_bank_forks(&bank_forks, bank0.clone(), leader, 1);
        let recipient_a = Pubkey::new_unique();
        let recipient_b = solana_keypair::Keypair::new();

        // Multiple on-chain writes to the same accounts + writes to leader fee accounts
        for target in [
            leader.id,
            leader.vote_address,
            recipient_a,
            recipient_a,
            recipient_b.pubkey(),
        ] {
            bank1.register_unique_recent_blockhash_for_test();
            bank1
                .transfer(10_000_000, &mint_keypair, &target)
                .expect("transfer must succeed");
        }
        // Close recipient_b back to 0 lamports within the same slot (lamports -> 0 must not mix in)
        let b_balance = bank1.get_balance(&recipient_b.pubkey());
        bank1.register_unique_recent_blockhash_for_test();
        bank1
            .transfer(b_balance - 5000, &recipient_b, &recipient_a)
            .expect("drain transfer must succeed");
        assert_eq!(bank1.get_balance(&recipient_b.pubkey()), 0);

        bank1.freeze();

        // Independently recompute expected LtHash from bank0 -> bank1 modified accounts
        let modified = bank1
            .rc
            .accounts
            .accounts_db
            .get_pubkey_account_for_slot(bank1.slot(), bank1.bank_id());
        assert!(!modified.is_empty());

        let mut expected = pre_lt_hash.0;
        for (pubkey, final_account) in &modified {
            if let Some(prev_account) = bank0.get_account(pubkey) {
                let prev_hash = AccountsDb::lt_hash_account(&prev_account, pubkey);
                expected.mix_out(&prev_hash.0);
            }
            if final_account.lamports() != 0 {
                let curr_hash = AccountsDb::lt_hash_account(final_account, pubkey);
                expected.mix_in(&curr_hash.0);
            }
        }
        let actual = bank1.accounts_lt_hash.lock().unwrap().0.clone();
        assert_eq!(
            actual, expected,
            "deferred AccountsLtHash must match exact serial recomputation (on-chain + fee deposit + account close)"
        );
    }
}
