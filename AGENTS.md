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
  - **Orthogonal Sections**: `[meta]` (identity, `dex_tag`, `program_id`, `aux_programs`), `[upgrade]` (`deploy_slot`, `elf_size_bytes`, `watch_upgrade`, `pause_switch`), `[screening]` (permissionless check, min cost bps, `anti_arb_checks`, decision), `[[accounts]]` (role, owner, cardinality, len, discriminator, obfuscation, `hot_action`, `dirty_trigger`, `init_guard`, `key_fields`), `[[pdas]]` (exact ordered `seeds` + mainnet `golden_example`), `[hot_path]` (`update_archetype`, clock/slot dependency, `slot_range_conservative_quote`), `[pricing]` (model, geometry strategy, `t22_support`, `tx_context_sensitive`, `blacklist_kind`, `revert_conditions`), `[routing]` + `[routing.jup6]`/`[routing.direct]` (`executors`, `requires_top_level_jup6`, `locks_vote_account`, `supports_jito`/`tpu`/`flashloan`/`cyclic_arb`, ordered `account_slice`, `payload_fields`, `trailing_sentinel`), `[cost]` (unified additive CU model & `fallback_loaded_accounts_bytes`), `[invariants]` (`pitfalls`), `[verification]` (live ELF SVM contract), and `[extensions.<slug>]`.

- **Architectural Boundaries & Extensibility**:
  - **Zero hot-path overhead**: Specs are consumed for human/agent alignment, automated tests, and compile-time static table/code generation (`const` tables). **Never** parse TOML or interpret dynamic spec rules on hot execution paths (`Ingress` / `Compute` / `Execution`).
  - **No math DSL**: Exact integer quoting and Stage-A concave geometry compilation remain handwritten, zero-Solana-SDK Rust in `mev-plugins/mev-v3/src/dex/<slug>.rs`, verified by live-ELF 0-ULP tests.
  - **Clean extensibility**: Put protocol-unique quirks in `[extensions.<slug>]` so new DEXes never block on schema changes. Promote an extension field into the core schema (as a backward-compatible optional field) once ≥ 2 DEXes share the mechanism; bump `schema_version` only on breaking changes.


