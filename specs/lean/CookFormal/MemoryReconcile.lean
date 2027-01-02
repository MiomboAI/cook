/-!
# CookFormal.MemoryReconcile

Machine-checked formalization of:
1. `MemoryPlan.reconcile()` (`eval/memory_utilization/planner.py:253-348`) over arbitrary finite ID lists
   (unbounded size, polymorphic over any `[DecidableEq α]`):
   - Pairwise disjointness (`active`, `shadow`, `unused`)
   - Zero hallucinated IDs (`active ∪ shadow ∪ unused ⊆ valid`)
   - Complete coverage (`valid ⊆ active ∪ shadow ∪ unused`)
   - Strict precedence (`Unused > Shadow > Active`, plus `forceUnused`)
   - Fail-safe default for omitted IDs (`omitted → unused`)
   - Exact structural idempotence (`reconcile ∘ reconcile = reconcile`)
   - Duplicate-free buckets & exact partition cardinality
2. Neighbor context expansion authorization soundness (`plugins/memory/ctl:970-1007`):
   - Reapplying the original authorization predicate `P` to every expanded context neighbor
     guarantees every returned memory row satisfies `P`.
-/

namespace CookFormal.MemoryReconcile

/-! ### Order-Preserving Deduplication (`list(dict.fromkeys(valid_ids))`) -/

def dedupAux [DecidableEq α] (seen : List α) : List α → List α
  | [] => []
  | x :: xs =>
    if x ∈ seen then
      dedupAux seen xs
    else
      x :: dedupAux (x :: seen) xs

/-- Exact model of Python's `list(dict.fromkeys(xs))` (preserves first-occurrence order). -/
def dedup [DecidableEq α] (xs : List α) : List α :=
  dedupAux [] xs

theorem mem_dedupAux [DecidableEq α] (seen : List α) (xs : List α) (a : α) :
    a ∈ dedupAux seen xs ↔ a ∈ xs ∧ a ∉ seen := by
  induction xs generalizing seen with
  | nil => simp [dedupAux]
  | cons x xs ih =>
    unfold dedupAux
    split
    · next hx =>
      rw [ih seen]
      constructor
      · intro ⟨h1, h2⟩
        exact ⟨List.mem_cons_of_mem x h1, h2⟩
      · intro ⟨h1, h2⟩
        rcases List.mem_cons.mp h1 with rfl | htail
        · exact absurd hx h2
        · exact ⟨htail, h2⟩
    · next hnx =>
      simp only [List.mem_cons, ih (x :: seen), not_or]
      constructor
      · intro h
        rcases h with rfl | ⟨h1, _, h3⟩
        · exact ⟨Or.inl rfl, hnx⟩
        · exact ⟨Or.inr h1, h3⟩
      · intro ⟨h1, h2⟩
        rcases h1 with rfl | htail
        · exact Or.inl rfl
        · by_cases hax : a = x
          · exact Or.inl hax
          · exact Or.inr ⟨htail, hax, h2⟩

theorem mem_dedup [DecidableEq α] (xs : List α) (a : α) :
    a ∈ dedup xs ↔ a ∈ xs := by
  unfold dedup
  rw [mem_dedupAux]
  simp

theorem nodup_dedupAux [DecidableEq α] (seen : List α) (xs : List α) :
    (dedupAux seen xs).Nodup := by
  induction xs generalizing seen with
  | nil => simp [dedupAux]
  | cons x xs ih =>
    unfold dedupAux
    split
    · exact ih seen
    · rw [List.nodup_cons]
      refine ⟨?_, ih (x :: seen)⟩
      rw [mem_dedupAux]
      intro ⟨_, hnot⟩
      exact hnot (List.mem_cons_self ..)

theorem nodup_dedup [DecidableEq α] (xs : List α) :
    (dedup xs).Nodup :=
  nodup_dedupAux [] xs

/-! ### `MemoryPlan.reconcile` Formal Model -/

structure MemoryPlan (α : Type) where
  active : List α
  shadow : List α
  unused : List α
  deriving DecidableEq, Repr

/-- Exact deterministic 3-way partition matching `MemoryPlan.reconcile()` in
    `eval/memory_utilization/planner.py:253-348`. -/
def reconcile [DecidableEq α]
    (valid : List α)
    (rawActive rawShadow rawUnused : List α)
    (forceUnused : List α := []) : MemoryPlan α :=
  let v := dedup valid
  let inU (x : α) : Bool := decide (x ∈ rawUnused ∨ x ∈ forceUnused)
  let inS (x : α) : Bool := decide (x ∈ rawShadow)
  let inA (x : α) : Bool := decide (x ∈ rawActive)
  { active := v.filter (fun x => !inU x && !inS x && inA x)
    shadow := v.filter (fun x => !inU x && inS x)
    unused := v.filter (fun x => inU x || (!inS x && !inA x)) }

/-- Direct single-pass recursive loop matching `for mid in valid_order:` in `planner.py:293-312`. -/
def reconcileLoop [DecidableEq α]
    (rawActive rawShadow rawUnused forceUnused : List α) : List α → MemoryPlan α
  | [] => { active := [], shadow := [], unused := [] }
  | mid :: rest =>
    let tail := reconcileLoop rawActive rawShadow rawUnused forceUnused rest
    if mid ∈ rawUnused ∨ mid ∈ forceUnused then
      { tail with unused := mid :: tail.unused }
    else if mid ∈ rawShadow then
      { tail with shadow := mid :: tail.shadow }
    else if mid ∈ rawActive then
      { tail with active := mid :: tail.active }
    else
      { tail with unused := mid :: tail.unused }

/-- Equivalence proof: our filter-based `reconcile` is structurally IDENTICAL (element-for-element,
    preserving order) to the single-pass `for mid in valid_order:` loop in `planner.py:293-312`. -/
theorem reconcile_eq_loop [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) :
    reconcile valid rawActive rawShadow rawUnused forceUnused =
      reconcileLoop rawActive rawShadow rawUnused forceUnused (dedup valid) := by
  unfold reconcile
  dsimp only
  generalize dedup valid = v
  induction v with
  | nil => rfl
  | cons mid rest ih =>
    unfold reconcileLoop
    rw [List.filter_cons, List.filter_cons, List.filter_cons]
    cases hloop : reconcileLoop rawActive rawShadow rawUnused forceUnused rest
    rw [hloop] at ih
    injection ih with hact hsh hnu
    by_cases hu : mid ∈ rawUnused ∨ mid ∈ forceUnused
    · have hbu : decide (mid ∈ rawUnused ∨ mid ∈ forceUnused) = true := decide_eq_true hu
      rw [hbu]
      simp only [hu, ↓reduceIte, Bool.not_true, Bool.false_and, Bool.true_or, Bool.false_eq_true,
        hact, hsh, hnu]
    · have hbu : decide (mid ∈ rawUnused ∨ mid ∈ forceUnused) = false := decide_eq_false hu
      rw [hbu]
      by_cases hs : mid ∈ rawShadow
      · have hbs : decide (mid ∈ rawShadow) = true := decide_eq_true hs
        rw [hbs]
        simp only [hu, hs, ↓reduceIte, Bool.not_false, Bool.not_true, Bool.true_and,
          Bool.false_and, Bool.false_or, Bool.false_eq_true, hact, hsh, hnu]
      · have hbs : decide (mid ∈ rawShadow) = false := decide_eq_false hs
        rw [hbs]
        by_cases ha : mid ∈ rawActive
        · have hba : decide (mid ∈ rawActive) = true := decide_eq_true ha
          rw [hba]
          simp only [hu, hs, ha, ↓reduceIte, Bool.not_false, Bool.not_true,
            Bool.true_and, Bool.and_false, Bool.false_or, Bool.false_eq_true, hact, hsh, hnu]
        · have hba : decide (mid ∈ rawActive) = false := decide_eq_false ha
          rw [hba]
          simp only [hu, hs, ha, ↓reduceIte, Bool.not_false, Bool.true_and,
            Bool.false_or, Bool.false_eq_true, hact, hsh, hnu]

/-! ### Exact Membership Characterizations -/

theorem mem_reconcile_active [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).active ↔
      id ∈ valid ∧ id ∉ rawUnused ∧ id ∉ forceUnused ∧ id ∉ rawShadow ∧ id ∈ rawActive := by
  simp [reconcile, mem_dedup, and_assoc]

theorem mem_reconcile_shadow [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow ↔
      id ∈ valid ∧ id ∉ rawUnused ∧ id ∉ forceUnused ∧ id ∈ rawShadow := by
  simp [reconcile, mem_dedup, and_assoc]

theorem mem_reconcile_unused [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused ↔
      id ∈ valid ∧ ((id ∈ rawUnused ∨ id ∈ forceUnused) ∨ (id ∉ rawShadow ∧ id ∉ rawActive)) := by
  simp [reconcile, mem_dedup]

/-! ### Required Core Theorems for `MemoryPlan.reconcile()` -/

theorem reconcile_disjoint_active_shadow [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).active →
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow := by
  rw [mem_reconcile_active, mem_reconcile_shadow]
  intro ⟨_, _, _, hns, _⟩ ⟨_, _, _, hs⟩
  exact hns hs

theorem reconcile_disjoint_active_unused [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).active →
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused := by
  rw [mem_reconcile_active, mem_reconcile_unused]
  intro ⟨_, hnu, hnf, _, ha⟩ ⟨_, hu⟩
  rcases hu with (h1 | h2) | ⟨_, hna⟩
  · exact hnu h1
  · exact hnf h2
  · exact hna ha

theorem reconcile_disjoint_shadow_unused [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow →
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused := by
  rw [mem_reconcile_shadow, mem_reconcile_unused]
  intro ⟨_, hnu, hnf, hs⟩ ⟨_, hu⟩
  rcases hu with (h1 | h2) | ⟨hns, _⟩
  · exact hnu h1
  · exact hnf h2
  · exact hns hs

/-- No hallucinated ID outside `valid` can ever appear in `active`, `shadow`, or `unused`. -/
theorem reconcile_no_hallucinations [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α) :
    (id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).active ∨
     id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow ∨
     id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused) →
    id ∈ valid := by
  rw [mem_reconcile_active, mem_reconcile_shadow, mem_reconcile_unused]
  rintro (h | h | h) <;> exact h.1

/-- Complete coverage: every ID in `valid` lands in `active`, `shadow`, or `unused`. -/
theorem reconcile_complete_coverage [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α)
    (hv : id ∈ valid) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).active ∨
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow ∨
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused := by
  rw [mem_reconcile_active, mem_reconcile_shadow, mem_reconcile_unused]
  by_cases hu : id ∈ rawUnused ∨ id ∈ forceUnused
  · exact Or.inr (Or.inr ⟨hv, Or.inl hu⟩)
  · rw [not_or] at hu
    by_cases hs : id ∈ rawShadow
    · exact Or.inr (Or.inl ⟨hv, hu.1, hu.2, hs⟩)
    · by_cases ha : id ∈ rawActive
      · exact Or.inl ⟨hv, hu.1, hu.2, hs, ha⟩
      · exact Or.inr (Or.inr ⟨hv, Or.inr ⟨hs, ha⟩⟩)

/-- Strict precedence: `Unused` (including `forceUnused`) dominates both `Shadow` and `Active`. -/
theorem reconcile_unused_dominates [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α)
    (hv : id ∈ valid)
    (hu : id ∈ rawUnused ∨ id ∈ forceUnused) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused ∧
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).active ∧
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow := by
  have hmem : id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused :=
    (mem_reconcile_unused ..).mpr ⟨hv, Or.inl hu⟩
  refine ⟨hmem, ?_, ?_⟩
  · intro ha
    exact reconcile_disjoint_active_unused valid rawActive rawShadow rawUnused forceUnused id ha hmem
  · intro hs
    exact reconcile_disjoint_shadow_unused valid rawActive rawShadow rawUnused forceUnused id hs hmem

/-- Strict precedence: when not in `Unused` (or `forceUnused`), `Shadow` beats `Active`. -/
theorem reconcile_shadow_beats_active [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α)
    (hv : id ∈ valid)
    (hnu : id ∉ rawUnused)
    (hnf : id ∉ forceUnused)
    (hs : id ∈ rawShadow) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow ∧
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).active ∧
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused := by
  have hmem : id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow :=
    (mem_reconcile_shadow ..).mpr ⟨hv, hnu, hnf, hs⟩
  refine ⟨hmem, ?_, ?_⟩
  · intro ha
    exact reconcile_disjoint_active_shadow valid rawActive rawShadow rawUnused forceUnused id ha hmem
  · exact reconcile_disjoint_shadow_unused valid rawActive rawShadow rawUnused forceUnused id hmem

/-- Fail-safe default: any valid ID omitted from all three raw buckets defaults strictly to `unused`. -/
theorem reconcile_omitted_fails_safe [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) (id : α)
    (hv : id ∈ valid)
    (hna : id ∉ rawActive)
    (hns : id ∉ rawShadow)
    (_hnu : id ∉ rawUnused) :
    id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused ∧
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).active ∧
    id ∉ (reconcile valid rawActive rawShadow rawUnused forceUnused).shadow := by
  have hmem : id ∈ (reconcile valid rawActive rawShadow rawUnused forceUnused).unused :=
    (mem_reconcile_unused ..).mpr ⟨hv, Or.inr ⟨hns, hna⟩⟩
  refine ⟨hmem, ?_, ?_⟩
  · intro ha
    exact reconcile_disjoint_active_unused valid rawActive rawShadow rawUnused forceUnused id ha hmem
  · intro hs
    exact reconcile_disjoint_shadow_unused valid rawActive rawShadow rawUnused forceUnused id hs hmem

private theorem filter_congr_mem {p q : α → Bool} :
    ∀ {xs : List α}, (∀ x ∈ xs, p x = q x) → xs.filter p = xs.filter q
  | [], _ => rfl
  | x :: xs, h => by
    have hx : p x = q x := h x (List.mem_cons_self ..)
    have hxs : xs.filter p = xs.filter q :=
      filter_congr_mem (fun y hy => h y (List.mem_cons_of_mem x hy))
    simp [List.filter_cons, hx, hxs]

/-- Exact structural idempotence: re-running `reconcile` on an already-reconciled plan produces
    the EXACT same `active`, `shadow`, and `unused` lists in the exact same order. -/
theorem reconcile_idempotent [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) :
    let p := reconcile valid rawActive rawShadow rawUnused forceUnused
    reconcile valid p.active p.shadow p.unused forceUnused = p := by
  intro p
  have hAct : (reconcile valid p.active p.shadow p.unused forceUnused).active = p.active := by
    unfold reconcile
    apply filter_congr_mem
    intro x hx
    have hxv : x ∈ valid := (mem_dedup valid x).mp hx
    apply Bool.eq_iff_iff.mpr
    simp only [Bool.and_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not,
      not_or]
    have hpA := mem_reconcile_active valid rawActive rawShadow rawUnused forceUnused x
    have hpS := mem_reconcile_shadow valid rawActive rawShadow rawUnused forceUnused x
    have hpU := mem_reconcile_unused valid rawActive rawShadow rawUnused forceUnused x
    change ((x ∉ p.unused ∧ x ∉ forceUnused) ∧ x ∉ p.shadow) ∧ x ∈ p.active ↔
      ((x ∉ rawUnused ∧ x ∉ forceUnused) ∧ x ∉ rawShadow) ∧ x ∈ rawActive
    rw [hpA, hpS, hpU]
    by_cases h1 : x ∈ rawUnused <;> by_cases h2 : x ∈ forceUnused <;>
      by_cases h3 : x ∈ rawShadow <;> by_cases h4 : x ∈ rawActive <;>
      simp [hxv, h1, h2, h3, h4]
  have hSh : (reconcile valid p.active p.shadow p.unused forceUnused).shadow = p.shadow := by
    unfold reconcile
    apply filter_congr_mem
    intro x hx
    have hxv : x ∈ valid := (mem_dedup valid x).mp hx
    apply Bool.eq_iff_iff.mpr
    simp only [Bool.and_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not,
      not_or]
    have hpS := mem_reconcile_shadow valid rawActive rawShadow rawUnused forceUnused x
    have hpU := mem_reconcile_unused valid rawActive rawShadow rawUnused forceUnused x
    change (x ∉ p.unused ∧ x ∉ forceUnused) ∧ x ∈ p.shadow ↔
      (x ∉ rawUnused ∧ x ∉ forceUnused) ∧ x ∈ rawShadow
    rw [hpS, hpU]
    by_cases h1 : x ∈ rawUnused <;> by_cases h2 : x ∈ forceUnused <;>
      by_cases h3 : x ∈ rawShadow <;> by_cases h4 : x ∈ rawActive <;>
      simp [hxv, h1, h2, h3, h4]
  have hUn : (reconcile valid p.active p.shadow p.unused forceUnused).unused = p.unused := by
    unfold reconcile
    apply filter_congr_mem
    intro x hx
    have hxv : x ∈ valid := (mem_dedup valid x).mp hx
    apply Bool.eq_iff_iff.mpr
    simp only [Bool.or_eq_true, Bool.and_eq_true, Bool.not_eq_true', decide_eq_true_eq,
      decide_eq_false_iff_not]
    have hpA := mem_reconcile_active valid rawActive rawShadow rawUnused forceUnused x
    have hpS := mem_reconcile_shadow valid rawActive rawShadow rawUnused forceUnused x
    have hpU := mem_reconcile_unused valid rawActive rawShadow rawUnused forceUnused x
    change (x ∈ p.unused ∨ x ∈ forceUnused) ∨ (x ∉ p.shadow ∧ x ∉ p.active) ↔
      (x ∈ rawUnused ∨ x ∈ forceUnused) ∨ (x ∉ rawShadow ∧ x ∉ rawActive)
    rw [hpA, hpS, hpU]
    by_cases h1 : x ∈ rawUnused <;> by_cases h2 : x ∈ forceUnused <;>
      by_cases h3 : x ∈ rawShadow <;> by_cases h4 : x ∈ rawActive <;>
      simp [hxv, h1, h2, h3, h4]
  cases hr : reconcile valid p.active p.shadow p.unused forceUnused
  cases hp : p
  rw [hr, hp] at hAct hSh hUn
  simp only at hAct hSh hUn
  subst hAct; subst hSh; subst hUn
  rfl

/-- Every output bucket is strictly duplicate-free even when `valid` or raw inputs contain duplicates. -/
theorem reconcile_nodup [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) :
    let p := reconcile valid rawActive rawShadow rawUnused forceUnused
    p.active.Nodup ∧ p.shadow.Nodup ∧ p.unused.Nodup := by
  have hnd : (dedup valid).Nodup := nodup_dedup valid
  exact ⟨hnd.filter _, hnd.filter _, hnd.filter _⟩

/-- Exact cardinality conservation: the three disjoint buckets partition `dedup valid` with zero loss
    and zero duplication. -/
theorem reconcile_partition_card [DecidableEq α]
    (valid rawActive rawShadow rawUnused forceUnused : List α) :
    let p := reconcile valid rawActive rawShadow rawUnused forceUnused
    p.active.length + p.shadow.length + p.unused.length = (dedup valid).length := by
  dsimp only
  rw [reconcile_eq_loop]
  generalize dedup valid = v
  induction v with
  | nil => rfl
  | cons mid rest ih =>
    unfold reconcileLoop
    dsimp only
    by_cases hu : mid ∈ rawUnused ∨ mid ∈ forceUnused
    · simp only [hu, ↓reduceIte, List.length_cons]; omega
    · by_cases hs : mid ∈ rawShadow
      · simp only [hu, hs, ↓reduceIte, List.length_cons]; omega
      · by_cases ha : mid ∈ rawActive
        · simp only [hu, hs, ha, ↓reduceIte, List.length_cons]; omega
        · simp only [hu, hs, ha, ↓reduceIte, List.length_cons]; omega

/-! ### Neighbor Context Expansion Re-Filtering (`plugins/memory/ctl:970-1007`) -/

/-- General neighbor context expansion that reapplies authorization predicate `P` to every neighbor
    selected by window relation `inWindow`, followed by arbitrary order/limit slicing (`slice`). -/
def expandNeighbors
    (P : Row → Bool)
    (inWindow : Row → Row → Bool)
    (events : List Row)
    (anchor : Row) : List Row :=
  events.filter (fun r => inWindow anchor r && P r)

/-- Parametric soundness theorem: reapplying authorization predicate `P` during neighbor expansion
    guarantees EVERY returned neighbor row satisfies `P`. -/
theorem neighbor_filter_sound
    (P : Row → Bool)
    (inWindow : Row → Row → Bool)
    (events : List Row)
    (anchor : Row) :
    ∀ r ∈ expandNeighbors P inWindow events anchor, P r = true := by
  intro r hr
  unfold expandNeighbors at hr
  rw [List.mem_filter] at hr
  exact (Bool.and_eq_true .. |>.mp hr.2).2

/-- Concrete model of a row in `events` (`plugins/memory/ctl:35-48`). -/
structure MemoryRow where
  seq       : Nat
  isoUtc    : String
  addr      : String
  direction : String
  sender    : String
  trust     : Option String
  text      : String
  deriving DecidableEq, Repr

/-- Exact query authorization & scope filter in `plugins/memory/ctl:846-880, 970-1007`. -/
structure AuthFilter where
  addr       : Option String
  direction  : Option String
  sender     : Option String
  trust      : Option String
  since      : Option String
  untilIso   : Option String
  excludeSeq : Option Nat
  deriving DecidableEq, Repr

/-- Exact predicate applied in `_run_fts`, `_run_substring`, and `cmd_search` context expansion. -/
def AuthFilter.allows (f : AuthFilter) (r : MemoryRow) : Bool :=
  (f.addr.map (fun a => r.addr == a)).getD true &&
  (f.direction.map (fun d => r.direction.toLower == d.toLower)).getD true &&
  (f.sender.map (fun s => r.sender.toLower == s.toLower)).getD true &&
  (f.trust.map (fun t => (r.trust.getD "").toLower == t.toLower)).getD true &&
  (f.since.map (fun s => decide (s ≤ r.isoUtc))).getD true &&
  (f.untilIso.map (fun u => decide (r.isoUtc ≤ u))).getD true &&
  (f.excludeSeq.map (fun ex => r.seq != ex)).getD true

/-- Exact `plugins/memory/ctl:993-1006` context expansion:
    uses `ctxAddr = f.addr.getD anchor.addr`, collects up to `k` rows with `seq < anchor.seq` and
    up to `k + 1` rows with `seq ≥ anchor.seq`, reapplying every clause of `f`. -/
def ctlExpandContext (events : List MemoryRow) (f : AuthFilter) (anchor : MemoryRow) (k : Nat) :
    List MemoryRow :=
  let ctxAddr := f.addr.getD anchor.addr
  let beforeRows :=
    (events.filter (fun r => r.addr == ctxAddr && decide (r.seq < anchor.seq) && f.allows r)).take k
  let afterRows :=
    (events.filter (fun r => r.addr == ctxAddr && decide (anchor.seq ≤ r.seq) && f.allows r)).take (k + 1)
  beforeRows.reverse ++ afterRows

/-- Every row returned by Cook's `plugins/memory/ctl` context expansion satisfies the full original
    authorization filter `f` AND is scoped strictly to `ctxAddr = f.addr.getD anchor.addr`. -/
theorem ctl_neighbor_filter_sound
    (events : List MemoryRow) (f : AuthFilter) (anchor : MemoryRow) (k : Nat) :
    ∀ r ∈ ctlExpandContext events f anchor k,
      f.allows r = true ∧ r.addr = f.addr.getD anchor.addr := by
  intro r hr
  unfold ctlExpandContext at hr
  simp only [List.mem_append, List.mem_reverse] at hr
  rcases hr with hb | ha
  · have hmem := List.mem_of_mem_take hb
    rw [List.mem_filter] at hmem
    simp only [Bool.and_eq_true, beq_iff_eq] at hmem
    exact ⟨hmem.2.2, hmem.2.1.1⟩
  · have hmem := List.mem_of_mem_take ha
    rw [List.mem_filter] at hmem
    simp only [Bool.and_eq_true, beq_iff_eq] at hmem
    exact ⟨hmem.2.2, hmem.2.1.1⟩

end CookFormal.MemoryReconcile
