# CookFormal — Standalone Lean 4.34.1 Formal Verification Suite

Machine-checked Lean 4 proofs for Cook's kernel reply-suppression contract, MemOrch memory
reconciliation & neighbor context filtering, bounded L0 hot-memory prompt truncation, and
unbounded-trace durable consumed-event ledger fencing.

- **Toolchain**: `leanprover/lean4:v4.34.1` (pure Lean 4 stdlib only — zero external packages, zero Mathlib, zero network access)
- **Zero Rust core modifications**: lives strictly in `specs/lean/`
- **Axiom hygiene**: `0` `sorry`, `0` `sorryAx`, `0` `native_decide`, `0` custom axioms — every exported theorem is audited by [`CookFormal/AxiomCheck.lean`](CookFormal/AxiomCheck.lean) and [`verify.sh`](verify.sh)

## How to Re-Run

```bash
export PATH="$HOME/.elan/bin:$PATH"
cd specs/lean
lake build
./verify.sh
```

To measure a full clean rebuild from scratch:

```bash
export PATH="$HOME/.elan/bin:$PATH"
cd specs/lean
lake clean && time lake build && ./verify.sh
```

---

## Proof Modules & Cook Source Traceability

### 1. [`CookFormal/SilenceReply.lean`](CookFormal/SilenceReply.lean)
Grounded in `src/kernel/reply.rs:167-201` (`trim_sentinel_wrappers`, `is_explicit_silence_sentinel`, `is_silence_reply`) and `src/kernel/worker.rs:3411-3433, 3521-3527` (`is_silent_for_event`, `deliver_with_disposition`).

| Theorem | Verified Property | Cook Source |
|---|---|---|
| `normalize_idempotent` | `normalize (normalize s) = normalize s` for all `s : List Char` | `src/kernel/reply.rs:167-188` |
| `trimMatches_idempotent` | `trimMatches p (trimMatches p xs) = trimMatches p xs` | `src/kernel/reply.rs:167-174` |
| `trimRight_eq_reverse_trimLeft_reverse` | Equivalence of right-trimming model with reversed left-trimming | `src/kernel/reply.rs:168` |
| `toAsciiUpper_idempotent` | ASCII uppercasing is idempotent across all Unicode `Char` | `src/kernel/reply.rs:187` |
| `isWrapperChar_toAsciiUpper` | Wrapper predicate commutes with ASCII uppercasing | `src/kernel/reply.rs:170` |
| `empty_always_suppressed` | Empty trimmed visible reply is suppressed in every mode | `src/kernel/reply.rs:182-184` |
| `silence_always_suppressed` | Canonical `SILENCE` / `NO_REPLY` is suppressed on Direct, Ambient, and Signal turns | `src/kernel/reply.rs:181-188`, `worker.rs:3521-3527` |
| `no_update_ambient_only` | Canonical `NO_UPDATE` is suppressed on Ambient/Signal, NEVER suppressed on Direct | `src/kernel/reply.rs:192-201`, `worker.rs:3521-3527` |
| `ambient_only_sentinels_never_suppressed_direct` | `SILENT`, `NO_UPDATE`, `HEARTBEAT_OK` suppressed on Ambient/Signal, delivered verbatim on Direct | `src/kernel/reply.rs:197-200`, `worker.rs:3521-3527` |
| `non_sentinel_never_suppressed` | Any non-empty non-sentinel visible reply is ALWAYS delivered verbatim in every mode | `src/kernel/reply.rs:181-201` |
| `direct_non_explicit_never_suppressed` | On Direct turns, any non-empty reply outside `{SILENCE, NO_REPLY}` is delivered verbatim | `src/kernel/reply.rs:181-188`, `worker.rs:3525` |
| `pure_wrappers_never_suppressed` | Non-empty pure-wrapper replies (`"[]"`, `"()"`) normalize to `[]` and are delivered verbatim | `src/kernel/reply.rs:186, 291-292` |
| `tab_inside_wrapper_nuance` | Code-vs-spec nuance: `'\t'` is absent from `trim_sentinel_wrappers`, so ``"`\tSILENCE\t`"`` is delivered verbatim | `src/kernel/reply.rs:170` |

### 2. [`CookFormal/MemoryReconcile.lean`](CookFormal/MemoryReconcile.lean)
Grounded in `eval/memory_utilization/planner.py:253-348` (`MemoryPlan.reconcile`) and `plugins/memory/ctl:970-1007` (`cmd_search` neighbor context re-filtering). Universally quantified over arbitrary finite ID lists of unbounded size (`[DecidableEq α]`).

| Theorem | Verified Property | Cook Source |
|---|---|---|
| `mem_dedup` / `nodup_dedup` | Order-preserving deduplication preserves membership and eliminates duplicates | `eval/memory_utilization/planner.py:267` |
| `reconcile_eq_loop` | Filter-based spec is structurally identical to `for mid in valid_order:` single-pass loop | `eval/memory_utilization/planner.py:293-312` |
| `reconcile_disjoint_active_shadow` | `active ∩ shadow = ∅` | `eval/memory_utilization/planner.py:304-312` |
| `reconcile_disjoint_active_unused` | `active ∩ unused = ∅` | `eval/memory_utilization/planner.py:304-312` |
| `reconcile_disjoint_shadow_unused` | `shadow ∩ unused = ∅` | `eval/memory_utilization/planner.py:304-312` |
| `reconcile_no_hallucinations` | Every ID in `active ∪ shadow ∪ unused` belongs to `valid` | `eval/memory_utilization/planner.py:268-286` |
| `reconcile_complete_coverage` | Every ID in `valid` lands in `active`, `shadow`, or `unused` | `eval/memory_utilization/planner.py:293-312` |
| `reconcile_unused_dominates` | `id ∈ valid ∧ (id ∈ rawUnused ∨ id ∈ forceUnused)` forces `id ∈ unused` only | `eval/memory_utilization/planner.py:304-305` |
| `reconcile_shadow_beats_active` | `id ∈ valid ∧ id ∉ rawUnused ∧ id ∉ forceUnused ∧ id ∈ rawShadow` places `id` strictly in `shadow` | `eval/memory_utilization/planner.py:306-307` |
| `reconcile_omitted_fails_safe` | Any valid ID omitted from all 3 raw buckets defaults strictly to `unused` | `eval/memory_utilization/planner.py:310-312` |
| `reconcile_idempotent` | Exact structural equality `reconcile valid p.active p.shadow p.unused forceUnused = p` | `eval/memory_utilization/planner.py:253-348` |
| `reconcile_nodup` | All three reconciled lists are strictly duplicate-free | `eval/memory_utilization/planner.py:267, 293-312` |
| `reconcile_partition_card` | `active.length + shadow.length + unused.length = (dedup valid).length` | `eval/memory_utilization/planner.py:293-312` |
| `neighbor_filter_sound` | Parametric soundness: reapplying authorization predicate `P` guarantees all expanded neighbors satisfy `P` | `plugins/memory/ctl:970-1007` |
| `ctl_neighbor_filter_sound` | Concrete `plugins/memory/ctl` `AuthFilter` (`addr`, `direction`, `sender`, `trust`, `since`, `until`, `excludeSeq`) soundness | `plugins/memory/ctl:970-1007` |

### 3. [`CookFormal/PromptTruncation.lean`](CookFormal/PromptTruncation.lean)
Grounded in `src/kernel/prompt.rs:14-16` (`MAX_HOT_MEMORY_CHARS = 12_000`, `HOT_MEMORY_HEAD_CHARS = 5_500`, `HOT_MEMORY_TAIL_CHARS = 6_500`) and `src/kernel/prompt.rs:191-230` (`format_hot_memory_window`).

| Theorem | Verified Property | Cook Source |
|---|---|---|
| `truncate_length_bounded` | Separator-budgeted output length `≤ maxLen` for ALL input lengths `n ∈ Nat` | `src/kernel/prompt.rs:191-230` |
| `truncate_preserves_short` | Inputs with `s.length ≤ maxLen` are returned identically | `src/kernel/prompt.rs:198-200` |
| `truncate_preserves_head_and_tail` | Exact prefix of length `headLen` & suffix of length `tailLen` preserved with zero overlap (`headLen < s.length - tailLen`) | `src/kernel/prompt.rs:201-215` |
| `cook_content_budget_bounded` | Cook's `5500 + 6500 = 12000` retained content budget is `≤ 12000` for all input lengths | `src/kernel/prompt.rs:14-16` |
| `cook_window_preserves_short` | Exact `format_hot_memory_window` returns inputs `≤ maxChars` identically | `src/kernel/prompt.rs:198-200` |
| `cook_window_retained_content_bounded` | Exact `format_hot_memory_window` keeps non-overlapping snapped head+tail content `≤ maxChars` | `src/kernel/prompt.rs:201-225` |
| `cook_window_preserves_prefix_and_suffix` | Snapped head is always a prefix of `s`; snapped tail is always a suffix of `s` | `src/kernel/prompt.rs:216-223` |
| `cook_window_total_length_bounded` | Total rendered length of `format_hot_memory_window` is `≤ maxChars + sep.length` | `src/kernel/prompt.rs:227-229` |
| `cook_window_unbudgeted_exceeds_max_general` / `cook_window_unbudgeted_exceeds_max` | **Code-vs-spec nuance**: with Cook's exact `12000 / 5500 / 6500` constants, a newline-free input of `12001` chars renders to `12000 + sep.length > 12000` because `sep` is not subtracted from `max_chars` | `src/kernel/prompt.rs:14-16, 199-229` |

### 4. [`CookFormal/LedgerFencing.lean`](CookFormal/LedgerFencing.lean)
Grounded in `src/kernel/worker.rs:45-80, 748-870, 1300-1325, 1602-2150, 3413-3433` and `src/store/spools.rs:480-590`. Proves invariants inductively over **unbounded** trace lengths (`Star Step s0 s`), complementing finite-state TLC verification.

| Theorem | Verified Property | Cook Source |
|---|---|---|
| `initState_safe` / `step_preserves_safe` / `reachable_safe` | Inductive invariant preservation across all `Dispatch`, `ExecuteAndCommit`, `Crash`, `Redeliver` transitions | `src/kernel/worker.rs:748-870, 1854-1990` |
| `consumed_monotone` | Durable `consumed` ledger never loses committed event IDs across unbounded crashes & restarts | `src/kernel/worker.rs:1686-1990` |
| `side_effect_implies_consumed` | Every executed side effect (including `SILENCE` turns) is permanently fenced in `consumed` | `src/kernel/worker.rs:2059-2099` |
| `at_most_once_side_effect` / `at_most_once_count` | No `EventId` ever executes its side effect twice (`sideEffects.Nodup` and `count e ≤ 1`) across ALL unbounded traces | `src/kernel/worker.rs:748-870, 1602-2099` |
| `committed_event_never_redispatched` | Once `e` commits to `consumed`, `e` remains consumed forever and can never re-enter `inflight` | `src/kernel/worker.rs:1637, 1854-1911` |
| `buggy_silence_allows_duplicate` | **Counterexample theorem (real bug in `worker.rs:3413-3433`)**: when `SILENCE` skips durable `consumed` commit (relying at most on a volatile cache cleared on crash), a concrete 5-step trace executes the same `EventId`'s side effect TWICE (`count 0 = 2`) | `src/kernel/worker.rs:3413-3433` |

---

## Code-vs-Spec Nuances Discovered

1. **Unfenced `SILENCE` ledger skip (`src/kernel/worker.rs:3413-3433`)**: In `deliver_with_disposition`, when `is_silent_for_event(event, trimmed)` is true, Cook immediately returns `DeliveryOutcome::Done { receipt_persisted: true }` *without* calling `save_prepared` or `append_consumed_ledger`. `retire_owned_event` then clears `.inflight` (`worker.rs:1310`), leaving no durable record in `state/prepared/consumed.jsonl`. If a `SILENCE` turn performed side effects (e.g., `cook ctl react` or a tool call) and the transport redelivers the event after `.inflight` is cleared or after a restart, `lookup_prepared` returns `Missing` and re-executes the turn. Formalized and proven via `buggy_silence_allows_duplicate`.
2. **Unbudgeted omission marker in hot-memory truncation (`src/kernel/prompt.rs:14-16, 191-230`)**: `MAX_HOT_MEMORY_CHARS = 12_000`, `HOT_MEMORY_HEAD_CHARS = 5_500`, and `HOT_MEMORY_TAIL_CHARS = 6_500` satisfy `5_500 + 6_500 = 12_000`, leaving zero budget reserved for the `…(omitted ~N middle chars of memory.md; …)…` banner (~140 chars). Thus retained content is strictly `≤ 12_000`, while total rendered output is bounded by `12_000 + sep.length` and strictly exceeds `12_000` on newline-free inputs longer than `12_000` chars (`cook_window_unbudgeted_exceeds_max`).
3. **Tab omission in sentinel wrapper trimming (`src/kernel/reply.rs:167-174`)**: `trim_sentinel_wrappers` trims `' '`, `'\n'`, `'\r'`, and punctuation/markdown wrappers, but omits `'\t'`. Outer `visible.trim()` removes leading/trailing tabs, yet tabs *inside* markdown wrappers (e.g., ``"`\tSILENCE\t`"``) stop `trim_sentinel_wrappers` and cause the message to be delivered verbatim (`tab_inside_wrapper_nuance`).
