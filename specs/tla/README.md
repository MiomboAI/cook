# Formal Verification Suite (TLA+ & TLC)

Exhaustive bounded model checking for Cook's durability, Layer 0 release promotion, recurring timer store, and Rally's distributed dispatch protocol. Every specification maps variables and transitions directly to the production Rust and Python implementations.

## Running All Models

```bash
./specs/tla/run_all_tlc.sh
```

Override defaults if needed:

```bash
TLA2TOOLS_JAR=/path/to/tla2tools.jar TLC_WORKERS=2 ./specs/tla/run_all_tlc.sh
```

Each specification ships with two configurations:
- **`<Model>.cfg`** (`REAL_CURRENT_CODE_WINDOW = FALSE` or `BUGGY_MODE = FALSE`): clean/fixed protocol — TLC asserts **0 invariant violations** across 100% of reachable bounded states.
- **`<Model>_Buggy.cfg`** (`REAL_CURRENT_CODE_WINDOW = TRUE` or `BUGGY_MODE = TRUE`): defect probe — TLC asserts that an explicit counterexample trace is found, proving the invariants are non-vacuous and confirming whether current production code matches an exploitable window.

---

## Model Summary & TLC Results

| Model | Grounded Implementation | Clean States Generated | Clean Distinct States | Clean Verdict | Buggy / Current-Code Probe | Real Production Code Verdict |
|---|---|---:|---:|---|---|---|
| `DeliveryAndSilence` | `src/kernel/worker.rs:740-900, 1306-1330, 1505-1536, 1602-2222, 3402-3495` | 5,648 | 1,836 | **PASS (0 violations)** | `REAL_CURRENT_CODE_WINDOW = TRUE` violates `SilentTurnFencedAfterCacheEviction` (132 distinct) & `NoDuplicateSideEffect` (551 distinct) | **CONFIRMED P0 BUG** at `src/kernel/worker.rs:3413-3432` (plus lines `2946`, `2969`, `3008`, `3073`, `3369`) |
| `Layer0Promotion` | `src/boot/mod.rs:97-285, 430-548, 598-660` | 874 | 442 | **PASS (0 violations)** | `REAL_CURRENT_CODE_WINDOW = TRUE` violates `AlwaysBootableValidVersion` (188 distinct), `CrashConvergesToVerifiedVersion` (172 distinct), & `NoStaleRetirementOfNewerPromotion` (1,286 distinct) | **CONFIRMED P0/P1 BUGS** at `src/boot/mod.rs:141-162` & `444-545` |
| `RecurringTimer` | `src/store/spools.rs:1120-1448`, `src/kernel/mod.rs:88` | 255 | 180 | **PASS (0 violations)** | `REAL_CURRENT_CODE_WINDOW = TRUE` violates `NoResurrectionAfterCancel` (146 distinct) & `AtMostOneSuccessorPerOccurrence` (279 distinct) | **CONFIRMED P0/P1 BUG** at `src/store/spools.rs:1215-1266` (`recover_abandoned_claims` is unlocked) |
| `RallyProtocol` | `Rally/tools/dispatcher/{intake,shared_work,reassignment,handover,permit,store}.py` | 17,320 | 4,940 | **PASS (0 violations)** | `BUGGY_MODE = TRUE` (seeded omission of confirm-release & handover expiry guards) violates `ReleasedBeforeReassigned` (9 distinct), `NoDualAuthorizedExecution` (120 distinct), & `ExpiredHandoverCannotCommit` (171 distinct) | **SAFELY GUARDED** in current Rally Python dispatcher |

---

## Detailed Findings & Minimal Fix Recommendations

### 1. `DeliveryAndSilence.tla` — Confirmed P0 Bug (`src/kernel/worker.rs:3413-3432`)

- **Invariants**: `NoDuplicateSideEffect`, `NoLostNormalReply`, `SilentTurnFencedAfterCacheEviction`.
- **What is safely guarded**: Normal visible replies write `PreparedDelivery(state="pending")`, publish idempotently to `state/outbox/`, update `state="published"` + append to 7-day durable `state/prepared/consumed.jsonl` (`worker.rs:2092`), and only evict from the 256-entry receipt cache after confirming presence in `consumed.jsonl` (`worker.rs:2151`). Failed receipt writes retain `.inflight` (`R8-02`).
- **Confirmed P0 defect (`REAL_CURRENT_CODE_WINDOW = TRUE`)**: In `deliver_with_disposition` (`src/kernel/worker.rs:3413-3432`), when `is_silent_for_event(event, trimmed)` returns `true` (`SILENCE` / `NO_REPLY`, or `NO_UPDATE` / `SILENT` / `HEARTBEAT_OK` / empty on ambient or signal events), the kernel skips both `save_prepared` and `append_consumed_ledger` yet returns `DeliveryOutcome::Done { receipt_persisted: true }`. `retire_owned_event` (`worker.rs:1306-1311`) then unlinks the inbox file and clears `.inflight`, leaving zero durable fence on disk. Any duplicate transport redelivery of the same logical event ID passes `lookup_prepared == Missing` and re-executes the turn and all irreversible tool side effects. (The same pattern exists at `worker.rs:2946-2948`, `2969-2971`, `3008-3010`, `3073-3075`, and `3369-3371`.)
- **Rust witness**: `tests/formal_properties.rs::witness_p0_silent_turn_duplicate_side_effect_replay`.
- **Minimal fix**: Persist a durable consumption record via `self.append_consumed_ledger(event, Self::event_payload_hash(event), now_ms())` before returning `DeliveryOutcome::Done { receipt_persisted }` on silent/suppressed exits (returning `receipt_persisted: false` if persistence fails so `.inflight` is retained per `R8-02`).

### 2. `Layer0Promotion.tla` — Confirmed P0/P1 Bugs (`src/boot/mod.rs:141-162`, `444-545`)

- **Invariants**: `AlwaysBootableValidVersion`, `NoStaleRetirementOfNewerPromotion`, `CrashConvergesToVerifiedVersion`.
- **Confirmed defects (`REAL_CURRENT_CODE_WINDOW = TRUE`)**:
  1. **Unverified `bin/previous` overwrite (`src/boot/mod.rs:141-144`)**: `promote_binary` unconditionally points `bin/previous` to `bin/current` even when `current` is still unverified (`pending_verify == true`). Two overlapping broken promotions erase the last known-good verified binary from `bin/previous` (`AlwaysBootableValidVersion` violated).
  2. **Swap-before-metadata crash window (`src/boot/mod.rs:145-162`)**: `promote_binary` flips `bin/current` before writing `state/last-promote.json`. A crash between line 145 and line 151 leaves `bin/current -> v2` with stale `PromoteMeta` naming `v1`; when `v2` passes health checks, `mark_promotion_verified` sees `meta.release_path != active_bin` and never marks `v2` verified (`CrashConvergesToVerifiedVersion` violated), losing its continuation note and leaving `v2` vulnerable to silent downgrade to `v1` on a later reload hiccup.
  3. **Unlocked read-modify-write stale retirement (`src/boot/mod.rs:444-545`)**: `mark_promotion_verified` reads `last-promote.json` (line 444), performs inbox/binding/receipt disk I/O (lines 486-533), and blindly overwrites `last-promote.json` (line 539) without locking or comparing `occurrence_id`. A concurrent `promote_binary(v2)` in that window has its metadata clobbered back to `{ release: v1, pending_verify: false }` (`NoStaleRetirementOfNewerPromotion` violated).
- **Rust witnesses**: `tests/formal_properties.rs::witness_p0_boot_overlapping_unverified_promotion_overwrites_previous`, `witness_p1_boot_crash_between_current_swap_and_meta_write`.
- **Minimal fix**: Serialize `promote_binary`, `mark_promotion_verified`, and `attempt_rollback` with a promotion lock (e.g., `state/.promote.lock`); refuse overwriting `bin/previous` with an unverified `current` (or refuse overlapping promotions while `pending_verify == true` for `current`); write `PromoteMeta` before flipping `bin/current`; CAS-check `occurrence_id` before retiring in `mark_promotion_verified`; and update/clear pending `PromoteMeta` on rollback.

### 3. `RecurringTimer.tla` — Confirmed P0/P1 Bug (`src/store/spools.rs:1215-1266`)

- **Invariants**: `NoResurrectionAfterCancel`, `AtMostOneSuccessorPerOccurrence`.
- **What is safely guarded**: Steady-state `claim`, `finish_fired`, and `cancel` (`spools.rs:1300-1448`) all serialize on `.timers.lock` (`flock`) and `finish_fired` aborts rescheduling when `!path.exists()` (`spools.rs:1331`).
- **Confirmed defect (`REAL_CURRENT_CODE_WINDOW = TRUE`)**: `recover_abandoned_claims` (`src/store/spools.rs:1215-1266`, called at kernel startup `src/kernel/mod.rs:88`) does **not** acquire `self.with_lock(...)`. After a kernel crash between writing successor `T2` (`spools.rs:1353`) and removing `.claiming-T1` (`spools.rs:1355`), a concurrent `cook ctl timers cancel <id>` holding `.timers.lock` unlinks `T2` (`removed = true`), unlocked `recover_abandoned_claims` then observes an empty `active_max_fire` and renames `.claiming-T1` back to active `T1`, and `cancel` ignores `NotFound` (`spools.rs:1435`) and returns `Ok(true)` — resurrecting the cancelled recurring timer forever (`NoResurrectionAfterCancel` and `AtMostOneSuccessorPerOccurrence` violated).
- **Rust witness**: `tests/formal_properties.rs::witness_p0_timer_unlocked_recover_races_locked_cancel`.
- **Minimal fix**: Wrap `TimerStore::recover_abandoned_claims` in `self.with_lock(|| { ... })`.

### 4. `RallyProtocol.tla` — Safely Guarded

- **Invariants**: `NoDualAuthorizedExecution`, `ReleasedBeforeReassigned`, `ExpiredHandoverCannotCommit`.
- **Verdict**: Rally's production Python dispatcher (`intake.py`, `shared_work.py`, `reassignment.py`, `handover.py`, `permit.py`, `store.py`) serializes all state transitions inside SQLite `BEGIN IMMEDIATE` transactions, enforces `state='moved'` confirmation with digest pinning before successor admission, checks `offered <= now < offered + LIFETIME` atomically before handover acceptance, and binds execution launches with one-use `O_EXCL` permit files. All 3 invariants hold across 17,320 generated / 4,940 distinct states. `RallyProtocol_Buggy.cfg` (`BUGGY_MODE = TRUE`) proves every invariant catches its corresponding omitted guard.
