import CookFormal

/-!
# CookFormal.AxiomCheck

Audits every exported theorem in `CookFormal` via `#print axioms` to guarantee:
- ZERO `sorryAx`
- ZERO custom axioms
- ZERO `Lean.ofReduceBool` / `Lean.trustCompiler` (`native_decide`)
Only the standard Lean 4 kernel axioms (`propext`, `Classical.choice`, `Quot.sound`) or no axioms
at all may appear.
-/

-- Module 1: CookFormal.SilenceReply
#print axioms CookFormal.SilenceReply.toAsciiUpper_idempotent
#print axioms CookFormal.SilenceReply.isWrapperChar_toAsciiUpper
#print axioms CookFormal.SilenceReply.trimMatches_idempotent
#print axioms CookFormal.SilenceReply.trimRight_eq_reverse_trimLeft_reverse
#print axioms CookFormal.SilenceReply.normalize_idempotent
#print axioms CookFormal.SilenceReply.empty_always_suppressed
#print axioms CookFormal.SilenceReply.silence_always_suppressed
#print axioms CookFormal.SilenceReply.no_update_ambient_only
#print axioms CookFormal.SilenceReply.ambient_only_sentinels_never_suppressed_direct
#print axioms CookFormal.SilenceReply.non_sentinel_never_suppressed
#print axioms CookFormal.SilenceReply.direct_non_explicit_never_suppressed
#print axioms CookFormal.SilenceReply.pure_wrappers_never_suppressed
#print axioms CookFormal.SilenceReply.tab_inside_wrapper_nuance

-- Module 2: CookFormal.MemoryReconcile
#print axioms CookFormal.MemoryReconcile.mem_dedup
#print axioms CookFormal.MemoryReconcile.nodup_dedup
#print axioms CookFormal.MemoryReconcile.reconcile_eq_loop
#print axioms CookFormal.MemoryReconcile.reconcile_disjoint_active_shadow
#print axioms CookFormal.MemoryReconcile.reconcile_disjoint_active_unused
#print axioms CookFormal.MemoryReconcile.reconcile_disjoint_shadow_unused
#print axioms CookFormal.MemoryReconcile.reconcile_no_hallucinations
#print axioms CookFormal.MemoryReconcile.reconcile_complete_coverage
#print axioms CookFormal.MemoryReconcile.reconcile_unused_dominates
#print axioms CookFormal.MemoryReconcile.reconcile_shadow_beats_active
#print axioms CookFormal.MemoryReconcile.reconcile_omitted_fails_safe
#print axioms CookFormal.MemoryReconcile.reconcile_idempotent
#print axioms CookFormal.MemoryReconcile.reconcile_nodup
#print axioms CookFormal.MemoryReconcile.reconcile_partition_card
#print axioms CookFormal.MemoryReconcile.neighbor_filter_sound
#print axioms CookFormal.MemoryReconcile.ctl_neighbor_filter_sound

-- Module 3: CookFormal.PromptTruncation
#print axioms CookFormal.PromptTruncation.truncate_length_bounded
#print axioms CookFormal.PromptTruncation.truncate_preserves_short
#print axioms CookFormal.PromptTruncation.truncate_preserves_head_and_tail
#print axioms CookFormal.PromptTruncation.cook_content_budget_bounded
#print axioms CookFormal.PromptTruncation.cook_window_preserves_short
#print axioms CookFormal.PromptTruncation.cook_window_retained_content_bounded
#print axioms CookFormal.PromptTruncation.cook_window_preserves_prefix_and_suffix
#print axioms CookFormal.PromptTruncation.cook_window_total_length_bounded
#print axioms CookFormal.PromptTruncation.cook_window_unbudgeted_exceeds_max_general
#print axioms CookFormal.PromptTruncation.cook_window_unbudgeted_exceeds_max

-- Module 4: CookFormal.LedgerFencing
#print axioms CookFormal.LedgerFencing.initState_safe
#print axioms CookFormal.LedgerFencing.step_preserves_safe
#print axioms CookFormal.LedgerFencing.reachable_safe
#print axioms CookFormal.LedgerFencing.consumed_monotone
#print axioms CookFormal.LedgerFencing.side_effect_implies_consumed
#print axioms CookFormal.LedgerFencing.at_most_once_side_effect
#print axioms CookFormal.LedgerFencing.at_most_once_count
#print axioms CookFormal.LedgerFencing.committed_event_never_redispatched
#print axioms CookFormal.LedgerFencing.buggy_silence_allows_duplicate
