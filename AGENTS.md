# Repository guidance for coding agents

## Cargo package names

This workspace contains both `agave-*` and `solana-*` packages. Do not infer a
package name from its directory. The authoritative Cargo package name is the
`name` field in the crate's `[package]` table.

Before running a package-scoped Cargo command, verify the name in the manifest.

## Conversation Logging in Git

All conversations with the user must be documented in full text within the Git repository (specifically stored in the `runner` sub-repository):
- **Directory**: `runner/chat/`
- **File Naming**: `YYYY-MM-DD-<topic>.md` (e.g. `2026-10-12-对话记录保存机制配置.md`)
- **Content Requirement**: Full text record of every Q&A turn between User and Agent (preserving prompts, context, and complete responses).
- **Workflow**: For each active conversation session, update/append to the corresponding Markdown file in `runner/chat/` so all discussions are tracked in Git under the `runner` repository.

## DEX Intermediate Protocol Spec (`mev-v3/dex_specs`)

All human contributors and coding agents working on DEX discovery, reverse engineering, integration, routing, CU estimation, or maintenance in `mev-plugins/mev-v3` **MUST** follow the DEX Protocol Spec (Schema v1) as the single source of truth (SSOT).

- **Authoritative Schema & Template**:
  - Specification: `mev-plugins/mev-v3/dex_specs/SCHEMA.md`
  - Blank Template: `mev-plugins/mev-v3/dex_specs/TEMPLATE.toml`
  - Lifecycle Directories:
    - `mev-plugins/mev-v3/dex_specs/candidates/<slug>.toml` — under reverse-engineering / screening
    - `mev-plugins/mev-v3/dex_specs/active/<slug>.toml` — integrated & verified on mainnet ELF
    - `mev-plugins/mev-v3/dex_specs/rejected/<slug>.toml` — screened out / deferred (with hard evidence & `deploy_slot`)

- **Mandatory Workflow (Spec-First, Zero Drift)**:
  1. **Check archives before researching**: Always search `dex_specs/active/` and `dex_specs/rejected/` before investigating a candidate DEX. Only re-evaluate a `rejected` DEX if its on-chain LoaderV3 `deploy_slot` has changed.
  2. **Stage 1 — Extract Spec before writing code**: Copy `TEMPLATE.toml` to `candidates/<slug>.toml` and document all extracted rules from ELF disassembly / source code / mainnet samples first. If disqualified (e.g., hard tax wall, anti-arb revert, no permissionless path), set `status = "rejected"`, record concrete evidence in `[screening]` / `[invariants]`, and move to `rejected/<slug>.toml` without polluting source code.
  3. **Stage 2 — Sync Spec to Source & Verify 0-ULP**: Sync all spec fields across `mev-v3` source modules, pass the live-ELF Agave SVM differential test (`0-ULP`, PDA mainnet vectors, multi-hop/flashloan/slot-age matrix, measured CU), then set `status = "active"`, assign `dex_tag`, and move to `active/<slug>.toml`.
  4. **Read before edit & sync on every change**: Before modifying any integrated DEX, read `active/<slug>.toml` (especially `[invariants].pitfalls`, `[routing]`, `[[pdas]]`, and `[cost]`). Any change to program IDs, `deploy_slot`, account layout/PDA seeds, hot-path archetype, routing slots/placeholders, `locks_vote_account`, upgrade pause switch, or CU parameters **MUST** update the corresponding `.toml` spec in the same change set.

- **Schema v1 Core Taxonomy & Sections (`schema_version = 1`)**:
  - **6 Primary Families (`meta.family`)**: `cpmm`, `bonding_curve`, `clmm`, `dlmm`, `clob`, `prop_amm`.
  - **Orthogonal Sections**: `[meta]` (identity, `dex_tag`, `program_id`, `aux_programs`), `[upgrade]` (`deploy_slot`, `aux_deploy_slots`, `elf_size_bytes`, `watch_upgrade`, `pause_switch`), `[screening]` (permissionless check, `min_oneway_cost_bps`, `anti_arb_checks`, decision), `[[accounts]]` (role, owner, cardinality including `per_pool_optional`, len, discriminator/`disc_offset`, obfuscation, `hot_action`, `dirty_trigger`, `init_guard`, `key_fields`), `[[pdas]]` (exact ordered typed `seeds` `lit:|hex:|pubkey:|i32_be:|i32_le:|i32_utf8:|i64_le:|u64_le:|u16_le:|u8:` + mainnet `golden_example`), `[hot_path]` (`update_archetype`, clock/slot dependency, `slot_range_conservative_quote`), `[pricing]` (model, geometry strategy, `t22_support`, `tx_context_sensitive`, `blacklist_kind`, `revert_conditions`), `[routing]` + `[routing.jup6]`/`[routing.direct]` (including optional `variants`, `direct.amount_in_offset`, `executors`, `requires_top_level_jup6`, `locks_vote_account`, `supports_jito`/`tpu`/`flashloan`/`cyclic_arb`, ordered `account_slice` with `writable = true|false|"if_present"` & `none_sentinel`, `payload_fields`, `trailing_sentinel`), `[cost]` + `[[cost.atoms]]` (atomic CU feature vector mapped to fixed `HopCuAtoms` slots `base | steps_crossed | empty_span | arrays_touched | sysvar_ix_count | t22_sides | ext_0 | ext_1` with `prior_cu` and `[min_cu, max_cu]` clamps for dynamic per-CPI feedback calibration, plus `fallback_loaded_accounts_bytes`), `[invariants]` (`pitfalls`), `[verification]` (live ELF SVM contract), and `[extensions.<slug>]` (note: TOML 1.0 integers are signed `i64`, so any 64-bit mask with MSB=1 MUST be stored as a `*_hex` string).

- **Compile-Time Forward Pipeline & Conformance Gate**:
  - `mev-plugins/mev-v3/build.rs` validates every `dex_specs/{active,rejected}/*.toml` at compile time and generates zero-SDK `const` tables in `src/dex/spec_registry.rs` (`ACTIVE_DEX_SPECS`, `REJECTED_DEX_SPECS`, `HopCuAtoms`, `dex_spec(tag)`), already consumed directly by `DexTag::requires_top_level_jup6`, `dex_locks_vote_account`, `v1_assembler` loaded-accounts fallback, `account_size::known_v3_watched_programs`, and `pruning::estimate_hop_cu_from_spec_prior`.
  - After adding or editing ANY spec or DEX wiring, run `cargo test -p mev-v3 --test dex_spec_conformance_tests` (verifies program IDs, routing flags, JUP6 discriminants, upgrade watches, loaded-account budgets, cryptographic ed25519 PDA golden vectors, and atomic CU prior evaluations).

- **Architectural Boundaries & Extensibility**:
  - **Zero hot-path overhead**: Specs are consumed for human/agent alignment, automated tests, and compile-time static table/code generation (`const` tables). **Never** parse TOML or interpret dynamic spec rules on hot execution paths (`Ingress` / `Compute` / `Execution`).
  - **No math DSL**: Exact integer quoting and Stage-A concave geometry compilation remain handwritten, zero-Solana-SDK Rust in `mev-plugins/mev-v3/src/dex/<slug>.rs`, verified by live-ELF 0-ULP tests.
  - **Atomic CU & anti-collinearity rule**: Every `active` DEX MUST declare `[[cost.atoms]]` at onboarding time (always including `base`; fold constant per-hop work into `base` and only split truly variable factors, keeping 1–5 active atoms per DEX to prevent regression collinearity) and expose matching zero-allocation `HopCuAtoms` counts from `exact_quote_gate` / `v1_assembler` so online per-CPI simulation feedback can calibrate weights within `[min_cu, max_cu]`.
  - **Clean extensibility**: Put protocol-unique quirks in `[extensions.<slug>]` (and protocol-specific variable CU branches in `ext_0` / `ext_1` atom slots) so new DEXes never block on schema changes. Promote an extension field into the core schema (as a backward-compatible optional field) once ≥ 2 DEXes share the mechanism; bump `schema_version` only on breaking changes.

## Offline MEV Replay & Step Analysis (`mev-step-replay-analysis`)

When investigating low MEV capture/simulation volume, auditing Jito misses, verifying 0-ULP quoting precision, or benchmarking `mev-v3` changes against a frozen mainnet checkpoint (`/home/chy/Git/mainnet/checkpoint`, mapped from LXC host `/opt/Git/mainnet`), read and follow the runbook stored in the `runner` sub-repository:
- **Runbook**: `runner/.agents/skills/mev-step-replay-analysis/SKILL.md`
- **HTTP / Telemetry / ELF Reference**: `runner/.agents/skills/mev-step-replay-analysis/references/step_http_and_diagnostics.md`
- **Helper Scripts**: `runner/.agents/skills/mev-step-replay-analysis/scripts/compare_replays.py` (BEFORE/AFTER A/B diff) and `runner/.agents/skills/mev-step-replay-analysis/scripts/step_probe.py` (HTTP sniper client for `./step --no-interactive`)
- **Hard Safety Rules**: Never stop/touch the live `runner` (port `9877`) or mutate `/home/chy/Git/mainnet/*`; always run `replay`/`step` in read-only CoW mode (`--checkpoint-dir`, `--out-dir` isolated, `--http-port 0` or `9879`); verify `scan_complete=true` from the first slot before comparing A/B metrics.



