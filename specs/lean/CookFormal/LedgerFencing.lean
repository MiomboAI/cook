/-!
# CookFormal.LedgerFencing

Machine-checked **unbounded-trace** inductive verification of Cook's durable consumed-event ledger
and crash/restart/redelivery fencing, complementing finite-state TLC exploration for ALL trace
lengths `k ∈ Nat`.

Grounded directly in:
- `src/kernel/worker.rs:45-80, 748-870, 1300-1325, 1602-2150` (durable `consumed.jsonl` ledger + `.inflight` claim)
- `src/kernel/worker.rs:3413-3433` (**REAL CODE-VS-SPEC NUANCE**: `deliver_with_disposition` returns
  `DeliveryOutcome::Done { receipt_persisted: true }` on `SILENCE` without calling `save_prepared`
  or `append_consumed_ledger`, clearing `.inflight` without fencing the `EventId` in `consumed.jsonl`!)
- `src/store/spools.rs:480-590` (inbox spool identity verification & retirement)

Proves:
1. For the **fixed durable-commit protocol** (where EVERY completed turn — including `SILENCE` —
   durably commits `e` to `consumed` before releasing `inflight`):
   - `consumed_monotone`: durable ledger never loses committed `EventId`s across crashes/restarts.
   - `side_effect_implies_consumed`: every executed side effect is permanently fenced in `consumed`.
   - `at_most_once_side_effect` & `at_most_once_count`: no `EventId` EVER executes its side effect
     more than once across ANY unbounded sequence of dispatches, commits, crashes, and redeliveries.
2. **Counterexample theorem (`buggy_silence_allows_duplicate`)**:
   If a `SILENCE` turn skips committing to the durable `consumed` ledger (relying at most on a
   volatile cache that clears on crash, mirroring `src/kernel/worker.rs:3413-3433`), there EXISTS a
   concrete reachable trace in which the exact same `EventId` executes its side effect TWICE!
-/

namespace CookFormal.LedgerFencing

abbrev EventId := Nat

/-- Reflexive-transitive closure of a transition relation (traces of ANY finite length `k ∈ Nat`). -/
inductive Star {α : Type} (R : α → α → Prop) : α → α → Prop where
  | refl (a : α) : Star R a a
  | tail {a b c : α} : Star R a b → R b c → Star R a c

/-! ### Part 1: Safe Durable-Ledger Protocol (Including `SILENCE` Commit) -/

structure LedgerState where
  consumed    : List EventId
  sideEffects : List EventId
  inflight    : Option EventId
  deriving DecidableEq, Repr

def initState : LedgerState :=
  { consumed := [], sideEffects := [], inflight := none }

/-- Single-step transitions of Cook's durable consumed-event fencing machine. -/
inductive Step : LedgerState → LedgerState → Prop where
  /-- Dispatch checks `e ∉ consumed` before claiming `inflight := some e`. -/
  | dispatch (s : LedgerState) (e : EventId)
      (hidle : s.inflight = none)
      (hfresh : e ∉ s.consumed) :
      Step s { s with inflight := some e }
  /-- Execute turn (normal reply OR `SILENCE`, with or without side effect) and durably commit `e`
      to `consumed` BEFORE releasing `inflight`. -/
  | executeAndCommit (s : LedgerState) (e : EventId) (isSilence : Bool) (didSideEffect : Bool)
      (hin : s.inflight = some e) :
      Step s {
        consumed := e :: s.consumed
        sideEffects := if didSideEffect then e :: s.sideEffects else s.sideEffects
        inflight := none
      }
  /-- Crash / restart: durable `consumed` and external `sideEffects` survive; volatile `inflight` clears. -/
  | crash (s : LedgerState) :
      Step s { s with inflight := none }
  /-- Duplicate redelivery of an already-consumed event `e ∈ consumed`: fenced as a no-op. -/
  | redeliver (s : LedgerState) (e : EventId)
      (hseen : e ∈ s.consumed) :
      Step s s

/-- Core inductive invariant maintained across ALL unbounded traces. -/
def SafeInv (s : LedgerState) : Prop :=
  (∀ e, s.inflight = some e → e ∉ s.consumed) ∧
  (∀ e, e ∈ s.sideEffects → e ∈ s.consumed) ∧
  s.sideEffects.Nodup

theorem initState_safe : SafeInv initState := by
  refine ⟨?_, ?_, ?_⟩
  · intro e h; simp [initState] at h
  · intro e h; simp [initState] at h
  · exact List.nodup_nil

theorem step_preserves_safe {s s' : LedgerState} (hinv : SafeInv s) (hstep : Step s s') :
    SafeInv s' := by
  rcases hinv with ⟨hInflightFresh, hSeConsumed, hNodup⟩
  cases hstep with
  | dispatch e _ hfresh =>
    refine ⟨?_, hSeConsumed, hNodup⟩
    intro x hx
    simp only [Option.some.injEq] at hx
    subst hx
    exact hfresh
  | executeAndCommit e _ didSideEffect hin =>
    have heNotConsumed : e ∉ s.consumed := hInflightFresh e hin
    have heNotSe : e ∉ s.sideEffects := fun hse => heNotConsumed (hSeConsumed e hse)
    refine ⟨?_, ?_, ?_⟩
    · intro x hx; simp at hx
    · intro x hx
      cases didSideEffect
      · simp only [Bool.false_eq_true, ↓reduceIte] at hx
        exact List.mem_cons_of_mem e (hSeConsumed x hx)
      · simp only [↓reduceIte, List.mem_cons] at hx
        rcases hx with rfl | htail
        · exact List.mem_cons_self ..
        · exact List.mem_cons_of_mem e (hSeConsumed x htail)
    · cases didSideEffect
      · simp only [Bool.false_eq_true, ↓reduceIte]
        exact hNodup
      · simp only [↓reduceIte]
        exact List.nodup_cons.mpr ⟨heNotSe, hNodup⟩
  | crash =>
    refine ⟨?_, hSeConsumed, hNodup⟩
    intro x hx; simp at hx
  | redeliver _ _ =>
    exact ⟨hInflightFresh, hSeConsumed, hNodup⟩

theorem reachable_safe {s : LedgerState} (htrace : Star Step initState s) : SafeInv s := by
  induction htrace with
  | refl => exact initState_safe
  | tail _ hstep ih => exact step_preserves_safe ih hstep

/-- Monotonicity of a single step on `consumed`. -/
theorem step_consumed_monotone {s s' : LedgerState} (hstep : Step s s') :
    ∀ e, e ∈ s.consumed → e ∈ s'.consumed := by
  intro e he
  cases hstep with
  | dispatch _ _ _ => exact he
  | executeAndCommit x _ _ _ => exact List.mem_cons_of_mem x he
  | crash => exact he
  | redeliver _ _ => exact he

/-- Durable ledger monotonicity across ANY unbounded trace (including arbitrary crashes & restarts):
    committed event IDs are NEVER lost from `consumed`. -/
theorem consumed_monotone {s₁ s₂ : LedgerState} (htrace : Star Step s₁ s₂) :
    ∀ e, e ∈ s₁.consumed → e ∈ s₂.consumed := by
  induction htrace with
  | refl => intro _ he; exact he
  | tail _ hstep ih => intro e he; exact step_consumed_monotone hstep e (ih e he)

/-- Every event that executed a side effect (including `SILENCE` turns) is permanently recorded in
    the durable `consumed` ledger. -/
theorem side_effect_implies_consumed {s : LedgerState} (htrace : Star Step initState s) :
    ∀ e, e ∈ s.sideEffects → e ∈ s.consumed :=
  (reachable_safe htrace).2.1

/-- At-most-once side-effect execution: across ANY unbounded sequence of dispatches, executions
    (normal or `SILENCE`), crashes, and duplicate redeliveries, NO `EventId` EVER appears twice
    in `sideEffects`. -/
theorem at_most_once_side_effect {s : LedgerState} (htrace : Star Step initState s) :
    s.sideEffects.Nodup :=
  (reachable_safe htrace).2.2

private theorem count_le_one_of_nodup [DecidableEq α] :
    ∀ {xs : List α}, xs.Nodup → ∀ x, xs.count x ≤ 1
  | [], _, _ => by simp
  | a :: xs, hnd, x => by
    rw [List.nodup_cons] at hnd
    have ih := count_le_one_of_nodup hnd.2 x
    rw [List.count_cons]
    by_cases hxa : a == x
    · have heq : a = x := eq_of_beq hxa
      subst heq
      have hzero : xs.count a = 0 := List.count_eq_zero.mpr hnd.1
      simp [hzero]
    · simp only [Bool.not_eq_true] at hxa
      simp [hxa]
      exact ih

/-- Explicit multiplicity corollary: every `EventId` executes its side effect at most 1 time. -/
theorem at_most_once_count {s : LedgerState} (htrace : Star Step initState s) (e : EventId) :
    s.sideEffects.count e ≤ 1 :=
  count_le_one_of_nodup (at_most_once_side_effect htrace) e

/-- Transitivity of `Star` (concatenation of arbitrary finite traces). -/
theorem Star.trans {α : Type} {R : α → α → Prop} {a b c : α}
    (h1 : Star R a b) (h2 : Star R b c) : Star R a c := by
  induction h2 with
  | refl => exact h1
  | tail _ hstep ih => exact Star.tail ih hstep

/-- Once any event `e` commits (including a `SILENCE` turn), `e` remains in `consumed` forever and
    can NEVER enter `inflight` again in ANY future reachable state (across arbitrary crashes and
    redeliveries). -/
theorem committed_event_never_redispatched
    {s₁ s₂ : LedgerState} {e : EventId}
    (hreach : Star Step initState s₁)
    (hcommitted : e ∈ s₁.consumed)
    (htrace : Star Step s₁ s₂) :
    e ∈ s₂.consumed ∧ s₂.inflight ≠ some e := by
  have hmem : e ∈ s₂.consumed := consumed_monotone htrace e hcommitted
  have hsafe : SafeInv s₂ := reachable_safe (Star.trans hreach htrace)
  refine ⟨hmem, ?_⟩
  intro hinf
  exact hsafe.1 e hinf hmem

/-! ### Part 2: Counterexample Theorem (Cook `worker.rs:3413-3433` Unfenced `SILENCE` Bug) -/

/-- State of the buggy protocol where `SILENCE` turns skip appending to durable `consumed`,
    relying only on a volatile in-memory cache that is wiped on crash. -/
structure BuggyState where
  consumed      : List EventId
  volatileCache : List EventId
  sideEffects   : List EventId
  inflight      : Option EventId
  deriving DecidableEq, Repr

def buggyInitState : BuggyState :=
  { consumed := [], volatileCache := [], sideEffects := [], inflight := none }

inductive BuggyStep : BuggyState → BuggyState → Prop where
  | dispatch (s : BuggyState) (e : EventId)
      (hidle : s.inflight = none)
      (hfreshDurable : e ∉ s.consumed)
      (hfreshVolatile : e ∉ s.volatileCache) :
      BuggyStep s { s with inflight := some e }
  | executeNormal (s : BuggyState) (e : EventId)
      (hin : s.inflight = some e) :
      BuggyStep s {
        consumed := e :: s.consumed
        volatileCache := e :: s.volatileCache
        sideEffects := e :: s.sideEffects
        inflight := none
      }
  /-- Buggy `SILENCE` path (mirrors `src/kernel/worker.rs:3413-3433`): executes turn side effect
      (e.g. tool call or emoji reaction), clears `inflight`, records ONLY in volatile memory, and
      SKIPS committing `e` to durable `consumed`. -/
  | executeBuggySilence (s : BuggyState) (e : EventId)
      (hin : s.inflight = some e) :
      BuggyStep s {
        consumed := s.consumed
        volatileCache := e :: s.volatileCache
        sideEffects := e :: s.sideEffects
        inflight := none
      }
  /-- Crash wipes volatile `inflight` AND `volatileCache`, leaving only durable `consumed`. -/
  | crash (s : BuggyState) :
      BuggyStep s { s with volatileCache := [], inflight := none }
  | redeliver (s : BuggyState) (e : EventId)
      (hseen : e ∈ s.consumed ∨ e ∈ s.volatileCache) :
      BuggyStep s s

/-- **Counterexample theorem**: if a `SILENCE` turn skips committing to the durable `consumed` ledger
    (relying only on a volatile cache that clears on crash), there EXISTS a concrete 5-step
    reachable trace where the exact same `EventId` (`0`) executes its side effect TWICE! -/
theorem buggy_silence_allows_duplicate :
    ∃ s : BuggyState, ∃ e : EventId,
      Star BuggyStep buggyInitState s ∧
      ¬ s.sideEffects.Nodup ∧
      s.sideEffects.count e = 2 := by
  let s0 : BuggyState := buggyInitState
  let s1 : BuggyState := { consumed := [], volatileCache := [], sideEffects := [], inflight := some 0 }
  let s2 : BuggyState := { consumed := [], volatileCache := [0], sideEffects := [0], inflight := none }
  let s3 : BuggyState := { consumed := [], volatileCache := [], sideEffects := [0], inflight := none }
  let s4 : BuggyState := { consumed := [], volatileCache := [], sideEffects := [0], inflight := some 0 }
  let s5 : BuggyState := { consumed := [], volatileCache := [0], sideEffects := [0, 0], inflight := none }
  have t1 : BuggyStep s0 s1 := BuggyStep.dispatch s0 0 rfl (by simp [s0, buggyInitState]) (by simp [s0, buggyInitState])
  have t2 : BuggyStep s1 s2 := BuggyStep.executeBuggySilence s1 0 rfl
  have t3 : BuggyStep s2 s3 := BuggyStep.crash s2
  have t4 : BuggyStep s3 s4 := BuggyStep.dispatch s3 0 rfl (by simp [s3]) (by simp [s3])
  have t5 : BuggyStep s4 s5 := BuggyStep.executeBuggySilence s4 0 rfl
  have htrace : Star BuggyStep buggyInitState s5 :=
    Star.tail (Star.tail (Star.tail (Star.tail (Star.tail (Star.refl s0) t1) t2) t3) t4) t5
  refine ⟨s5, 0, htrace, ?_, ?_⟩
  · simp [s5]
  · simp [s5]

end CookFormal.LedgerFencing
