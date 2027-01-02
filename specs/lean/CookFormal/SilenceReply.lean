/-!
# CookFormal.SilenceReply

Machine-checked formalization of Cook's reply silence normalization and ambient vs. direct
suppression rules, grounded directly in:
- `src/kernel/reply.rs:167-201` (`trim_sentinel_wrappers`, `is_explicit_silence_sentinel`, `is_silence_reply`)
- `src/kernel/worker.rs:3411-3433, 3521-3527` (`is_silent_for_event`, `deliver_with_disposition`)
-/

namespace CookFormal.SilenceReply

/-- Exact 14 wrapper characters stripped by `trim_sentinel_wrappers` in `src/kernel/reply.rs:167-174`. -/
def isWrapperChar (c : Char) : Bool :=
  c == '`' || c == '*' || c == '_' || c == '"' || c == '\'' ||
  c == '.' || c == '!' || c == '[' || c == ']' || c == '(' ||
  c == ')' || c == ' ' || c == '\n' || c == '\r'

/-- ASCII uppercase canonicalization matching Rust's `eq_ignore_ascii_case`. -/
def toAsciiUpper (c : Char) : Char :=
  if 'a' ≤ c && c ≤ 'z' then
    Char.ofNat (c.toNat - 32)
  else
    c

/-- Drop leading elements matching predicate `p`. -/
def trimLeft (p : α → Bool) : List α → List α
  | [] => []
  | x :: xs => if p x then trimLeft p xs else x :: xs

/-- Drop trailing elements matching predicate `p`. -/
def trimRight (p : α → Bool) : List α → List α
  | [] => []
  | x :: xs =>
    match trimRight p xs with
    | [] => if p x then [] else [x]
    | ys => x :: ys

/-- Strip both leading and trailing elements matching `p` (exact model of Rust's `str::trim_matches`). -/
def trimMatches (p : α → Bool) (xs : List α) : List α :=
  trimRight p (trimLeft p xs)

/-- Exact mirror of `trim_sentinel_wrappers` (`src/kernel/reply.rs:167-174`). -/
def trimSentinelWrappers (s : List Char) : List Char :=
  trimMatches isWrapperChar s

/-- Canonical sentinel normalization: strip outer sentinel wrappers and uppercase ASCII letters. -/
def normalize (s : List Char) : List Char :=
  (trimSentinelWrappers s).map toAsciiUpper

/-- Explicit control sentinels suppressed on EVERY turn (direct, ambient, and signal). -/
def explicitSentinels : List (List Char) :=
  ["SILENCE".toList, "NO_REPLY".toList]

/-- Extended sentinels suppressed ONLY on ambient and signal turns (never on direct messages). -/
def ambientOnlySentinels : List (List Char) :=
  ["SILENT".toList, "NO_UPDATE".toList, "HEARTBEAT_OK".toList]

/-- Exact mirror of `is_explicit_silence_sentinel` (`src/kernel/reply.rs:181-188`). -/
def isExplicitSilenceSentinel (visibleTrimmed : List Char) : Bool :=
  if visibleTrimmed.isEmpty then
    true
  else
    let norm := normalize visibleTrimmed
    !norm.isEmpty && (norm == "SILENCE".toList || norm == "NO_REPLY".toList)

/-- Exact mirror of `is_silence_reply` (`src/kernel/reply.rs:192-201`). -/
def isSilenceReply (visibleTrimmed : List Char) : Bool :=
  if isExplicitSilenceSentinel visibleTrimmed then
    true
  else
    let norm := normalize visibleTrimmed
    !norm.isEmpty &&
      (norm == "SILENT".toList || norm == "NO_UPDATE".toList || norm == "HEARTBEAT_OK".toList)

/-- Turn delivery mode (`src/kernel/worker.rs:3521-3527`). -/
inductive TurnMode where
  | direct   -- `EventKind::Message && !event.ambient`
  | ambient  -- `event.ambient == true`
  | signal   -- `EventKind::Signal`
  deriving DecidableEq, Repr

/-- Exact mirror of `is_silent_for_event` (`src/kernel/worker.rs:3521-3527`). -/
def isSilentForEvent (mode : TurnMode) (visibleTrimmed : List Char) : Bool :=
  match mode with
  | .ambient | .signal => isSilenceReply visibleTrimmed
  | .direct => isExplicitSilenceSentinel visibleTrimmed

/-- Kernel outbound classification for a trimmed visible reply (`src/kernel/worker.rs:3413`). -/
inductive ReplyDecision where
  | deliver (text : List Char)
  | suppress
  deriving DecidableEq, Repr

/-- Classify a trimmed visible reply as either `suppress` or verbatim `deliver`. -/
def classifyReply (mode : TurnMode) (visibleTrimmed : List Char) : ReplyDecision :=
  if isSilentForEvent mode visibleTrimmed then
    .suppress
  else
    .deliver visibleTrimmed

/-! ### Helper Lemmas for Trimming and ASCII Case-Folding -/

private theorem toNat_ofNat_lt_surrogate {n : Nat} (hlt : n < 0xd800) :
    (Char.ofNat n).toNat = n := by
  have hvalid : Nat.isValidChar n := Or.inl hlt
  simp [Char.ofNat, Char.ofNatAux, hvalid, Char.toNat]

theorem toAsciiUpper_idempotent (c : Char) :
    toAsciiUpper (toAsciiUpper c) = toAsciiUpper c := by
  unfold toAsciiUpper
  by_cases h : 'a' ≤ c && c ≤ 'z'
  · simp only [h, ↓reduceIte]
    have h1 : 97 ≤ c.toNat ∧ c.toNat ≤ 122 := by
      simp only [Bool.and_eq_true, decide_eq_true_eq] at h
      exact ⟨h.1, h.2⟩
    have hval : (Char.ofNat (c.toNat - 32)).toNat = c.toNat - 32 :=
      toNat_ofNat_lt_surrogate (by omega)
    have hnot : ¬('a' ≤ Char.ofNat (c.toNat - 32) && Char.ofNat (c.toNat - 32) ≤ 'z') := by
      simp only [Bool.and_eq_true, decide_eq_true_eq, not_and]
      intro hge
      have : 97 ≤ (Char.ofNat (c.toNat - 32)).toNat := hge
      omega
    simp [hnot]
  · simp [h]

theorem isWrapperChar_toAsciiUpper (c : Char) :
    isWrapperChar (toAsciiUpper c) = isWrapperChar c := by
  unfold toAsciiUpper
  by_cases h : 'a' ≤ c && c ≤ 'z'
  · simp only [h, ↓reduceIte]
    have hrange : 97 ≤ c.toNat ∧ c.toNat ≤ 122 := by
      simp only [Bool.and_eq_true, decide_eq_true_eq] at h
      exact ⟨h.1, h.2⟩
    have hval : (Char.ofNat (c.toNat - 32)).toNat = c.toNat - 32 :=
      toNat_ofNat_lt_surrogate (by omega)
    have hfalse1 : isWrapperChar (Char.ofNat (c.toNat - 32)) = false := by
      unfold isWrapperChar
      simp only [Bool.or_eq_false_iff, beq_eq_false_iff_ne, ne_eq]
      refine ⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨?_, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩ <;>
        (intro heq; have := congrArg Char.toNat heq; simp [hval] at this; omega)
    have hfalse2 : isWrapperChar c = false := by
      unfold isWrapperChar
      simp only [Bool.or_eq_false_iff, beq_eq_false_iff_ne, ne_eq]
      refine ⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨?_, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩ <;>
        (intro heq; have := congrArg Char.toNat heq; simp at this; omega)
    rw [hfalse1, hfalse2]
  · simp [h]

theorem trimLeft_head_false {p : α → Bool} :
    ∀ {xs : List α} {y : α} {ys : List α}, trimLeft p xs = y :: ys → p y = false
  | [], _, _, h => by simp [trimLeft] at h
  | x :: xs, y, ys, h => by
    unfold trimLeft at h
    cases hx : p x
    · rw [hx] at h
      simp only [Bool.false_eq_true, ↓reduceIte, List.cons.injEq] at h
      exact h.1 ▸ hx
    · rw [hx] at h
      simp only [↓reduceIte] at h
      exact trimLeft_head_false h

theorem trimLeft_idempotent (p : α → Bool) :
    ∀ xs : List α, trimLeft p (trimLeft p xs) = trimLeft p xs
  | [] => rfl
  | x :: xs => by
    cases hx : p x
    · simp only [trimLeft, hx, Bool.false_eq_true, ↓reduceIte]
    · simp only [trimLeft, hx, ↓reduceIte]
      exact trimLeft_idempotent p xs

theorem trimRight_idempotent (p : α → Bool) :
    ∀ xs : List α, trimRight p (trimRight p xs) = trimRight p xs
  | [] => rfl
  | x :: xs => by
    have ih := trimRight_idempotent p xs
    cases htr : trimRight p xs with
    | nil =>
      cases hx : p x
      · simp [trimRight, htr, hx]
      · simp [trimRight, htr, hx]
    | cons y ys =>
      rw [htr] at ih
      calc
        trimRight p (trimRight p (x :: xs))
            = trimRight p (x :: y :: ys) := by simp [trimRight, htr]
        _   = x :: y :: ys := by rw [trimRight, ih]
        _   = trimRight p (x :: xs) := by simp [trimRight, htr]

theorem trimLeft_trimRight_of_head_false {p : α → Bool} {x : α} (hx : p x = false) (xs : List α) :
    trimLeft p (trimRight p (x :: xs)) = trimRight p (x :: xs) := by
  unfold trimRight
  cases trimRight p xs with
  | nil => simp [trimLeft, hx]
  | cons y ys => simp [trimLeft, hx]

theorem trimMatches_idempotent (p : α → Bool) (xs : List α) :
    trimMatches p (trimMatches p xs) = trimMatches p xs := by
  unfold trimMatches
  cases hl : trimLeft p xs with
  | nil => simp [trimRight, trimLeft]
  | cons y ys =>
    have hy : p y = false := trimLeft_head_false hl
    rw [trimLeft_trimRight_of_head_false hy ys]
    exact trimRight_idempotent p (y :: ys)

theorem trimLeft_map (p : β → Bool) (f : α → β) :
    ∀ xs : List α, trimLeft p (xs.map f) = (trimLeft (fun a => p (f a)) xs).map f
  | [] => rfl
  | x :: xs => by
    simp only [List.map_cons, trimLeft]
    by_cases h : p (f x) = true
    · simp only [h, ↓reduceIte]
      exact trimLeft_map p f xs
    · simp [h]

theorem trimRight_map (p : β → Bool) (f : α → β) :
    ∀ xs : List α, trimRight p (xs.map f) = (trimRight (fun a => p (f a)) xs).map f
  | [] => rfl
  | x :: xs => by
    simp only [List.map_cons, trimRight, trimRight_map p f xs]
    cases trimRight (fun a => p (f a)) xs with
    | nil =>
      by_cases h : p (f x) = true
      · simp [h]
      · simp [h]
    | cons y ys =>
      simp

theorem trimMatches_map (p : β → Bool) (f : α → β) (xs : List α) :
    trimMatches p (xs.map f) = (trimMatches (fun a => p (f a)) xs).map f := by
  unfold trimMatches
  rw [trimLeft_map, trimRight_map]

theorem trimRight_of_all_true {p : α → Bool} :
    ∀ {xs : List α}, (∀ x ∈ xs, p x = true) → trimRight p xs = []
  | [], _ => rfl
  | x :: xs, hall => by
    have hx : p x = true := hall x (List.mem_cons_self ..)
    have hxs : trimRight p xs = [] :=
      trimRight_of_all_true (fun y hy => hall y (List.mem_cons_of_mem _ hy))
    simp [trimRight, hxs, hx]

theorem trimLeft_of_all_true {p : α → Bool} :
    ∀ {xs : List α}, (∀ x ∈ xs, p x = true) → trimLeft p xs = []
  | [], _ => rfl
  | x :: xs, hall => by
    have hx : p x = true := hall x (List.mem_cons_self ..)
    simp only [trimLeft, hx, ↓reduceIte]
    exact trimLeft_of_all_true (fun y hy => hall y (List.mem_cons_of_mem _ hy))

theorem trimRight_eq_reverse_trimLeft_reverse (p : α → Bool) :
    ∀ xs : List α, trimRight p xs = (trimLeft p xs.reverse).reverse := by
  have haux : ∀ (ys : List α) (x : α),
      trimLeft p (ys ++ [x]) =
        match trimLeft p ys with
        | [] => if p x then [] else [x]
        | z :: zs => z :: (zs ++ [x]) := by
    intro ys x
    induction ys with
    | nil =>
      simp [trimLeft]
    | cons y ys ih =>
      simp only [List.cons_append, trimLeft]
      cases hy : p y
      · simp
      · simp [ih]
  intro xs
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.reverse_cons, haux, trimRight, ih]
    cases htl : trimLeft p xs.reverse with
    | nil =>
      simp only [List.reverse_nil]
      by_cases h : p x = true <;> simp [h]
    | cons z zs =>
      simp [List.reverse_cons]

/-! ### Main Theorems -/

/-- Normalization (`trim_sentinel_wrappers` + ASCII uppercasing) is strictly idempotent for all inputs. -/
theorem normalize_idempotent (s : List Char) :
    normalize (normalize s) = normalize s := by
  unfold normalize trimSentinelWrappers
  rw [trimMatches_map]
  have hpred : (fun a => isWrapperChar (toAsciiUpper a)) = isWrapperChar := by
    funext c
    exact isWrapperChar_toAsciiUpper c
  rw [hpred, trimMatches_idempotent, List.map_map]
  have hcomp : toAsciiUpper ∘ toAsciiUpper = toAsciiUpper := by
    funext c
    exact toAsciiUpper_idempotent c
  rw [hcomp]

/-- Empty visible replies are always suppressed in every turn mode. -/
theorem empty_always_suppressed (mode : TurnMode) :
    classifyReply mode [] = .suppress := by
  cases mode <;> rfl

/-- Canonical `SILENCE` or `NO_REPLY` is ALWAYS suppressed on BOTH `Direct` and `Ambient` (and `Signal`) turns. -/
theorem silence_always_suppressed (mode : TurnMode) (s : List Char)
    (h : normalize s = "SILENCE".toList ∨ normalize s = "NO_REPLY".toList) :
    classifyReply mode s = .suppress := by
  have hexp : isExplicitSilenceSentinel s = true := by
    unfold isExplicitSilenceSentinel
    cases hs : s.isEmpty
    · simp only [Bool.false_eq_true, ↓reduceIte]
      rcases h with h1 | h2
      · simp [h1]
      · simp [h2]
    · simp
  have hsil : isSilenceReply s = true := by
    unfold isSilenceReply
    simp [hexp]
  unfold classifyReply isSilentForEvent
  cases mode <;> simp [hexp, hsil]

/-- `NO_UPDATE` is suppressed on `Ambient` (and `Signal`) turns, and NEVER suppressed on `Direct` turns. -/
theorem no_update_ambient_only (s : List Char)
    (h : normalize s = "NO_UPDATE".toList) :
    classifyReply .ambient s = .suppress ∧
    classifyReply .signal s = .suppress ∧
    classifyReply .direct s = .deliver s := by
  have hne : s.isEmpty = false := by
    cases s with
    | nil => simp [normalize, trimSentinelWrappers, trimMatches, trimLeft, trimRight] at h
    | cons _ _ => rfl
  have hexp : isExplicitSilenceSentinel s = false := by
    unfold isExplicitSilenceSentinel
    simp [hne, h]
  have hsil : isSilenceReply s = true := by
    unfold isSilenceReply
    simp [hexp, h]
  refine ⟨?_, ?_, ?_⟩ <;> simp [classifyReply, isSilentForEvent, hexp, hsil]

/-- All three ambient-only sentinels (`NO_UPDATE`, `SILENT`, `HEARTBEAT_OK`) are suppressed on
    ambient/signal turns and delivered verbatim on direct turns. -/
theorem ambient_only_sentinels_never_suppressed_direct (s : List Char)
    (h : normalize s ∈ ambientOnlySentinels) :
    classifyReply .ambient s = .suppress ∧
    classifyReply .signal s = .suppress ∧
    classifyReply .direct s = .deliver s := by
  have hne : s.isEmpty = false := by
    cases s with
    | nil =>
      simp [normalize, trimSentinelWrappers, trimMatches, trimLeft, trimRight,
        ambientOnlySentinels] at h
    | cons _ _ => rfl
  simp only [ambientOnlySentinels, List.mem_cons, List.not_mem_nil, or_false] at h
  rcases h with h1 | h2 | h3
  · have hexp : isExplicitSilenceSentinel s = false := by
      unfold isExplicitSilenceSentinel; simp [hne, h1]
    have hsil : isSilenceReply s = true := by
      unfold isSilenceReply; simp [hexp, h1]
    exact ⟨by simp [classifyReply, isSilentForEvent, hsil],
           by simp [classifyReply, isSilentForEvent, hsil],
           by simp [classifyReply, isSilentForEvent, hexp]⟩
  · exact no_update_ambient_only s h2
  · have hexp : isExplicitSilenceSentinel s = false := by
      unfold isExplicitSilenceSentinel; simp [hne, h3]
    have hsil : isSilenceReply s = true := by
      unfold isSilenceReply; simp [hexp, h3]
    exact ⟨by simp [classifyReply, isSilentForEvent, hsil],
           by simp [classifyReply, isSilentForEvent, hsil],
           by simp [classifyReply, isSilentForEvent, hexp]⟩

/-- Any non-empty visible reply whose normalized token is not a sentinel is ALWAYS delivered verbatim. -/
theorem non_sentinel_never_suppressed (mode : TurnMode) (s : List Char)
    (hne : s ≠ [])
    (hnot : normalize s ∉ explicitSentinels ++ ambientOnlySentinels) :
    classifyReply mode s = .deliver s := by
  have hempty : s.isEmpty = false := by
    cases s with
    | nil => exact absurd rfl hne
    | cons _ _ => rfl
  simp only [explicitSentinels, ambientOnlySentinels, List.cons_append, List.nil_append,
    List.mem_cons, List.not_mem_nil, or_false, not_or] at hnot
  rcases hnot with ⟨h1, h2, h3, h4, h5⟩
  have hb1 : (normalize s == "SILENCE".toList) = false := beq_false_of_ne h1
  have hb2 : (normalize s == "NO_REPLY".toList) = false := beq_false_of_ne h2
  have hb3 : (normalize s == "SILENT".toList) = false := beq_false_of_ne h3
  have hb4 : (normalize s == "NO_UPDATE".toList) = false := beq_false_of_ne h4
  have hb5 : (normalize s == "HEARTBEAT_OK".toList) = false := beq_false_of_ne h5
  have hexp : isExplicitSilenceSentinel s = false := by
    unfold isExplicitSilenceSentinel
    simp only [hempty, Bool.false_eq_true, ↓reduceIte, hb1, hb2, Bool.or_false, Bool.and_false]
  have hsil : isSilenceReply s = false := by
    unfold isSilenceReply
    simp only [hexp, Bool.false_eq_true, ↓reduceIte, hb3, hb4, hb5, Bool.or_false, Bool.and_false]
  unfold classifyReply isSilentForEvent
  cases mode <;> simp [hexp, hsil]

/-- On `Direct` turns, any non-empty visible reply whose normalized token is neither `SILENCE` nor
    `NO_REPLY` is delivered verbatim (covering `NO_UPDATE`, `SILENT`, `HEARTBEAT_OK`, `[]`, etc.). -/
theorem direct_non_explicit_never_suppressed (s : List Char)
    (hne : s ≠ [])
    (hnot : normalize s ∉ explicitSentinels) :
    classifyReply .direct s = .deliver s := by
  have hempty : s.isEmpty = false := by
    cases s with
    | nil => exact absurd rfl hne
    | cons _ _ => rfl
  simp only [explicitSentinels, List.mem_cons, List.not_mem_nil, or_false, not_or] at hnot
  have hb1 : (normalize s == "SILENCE".toList) = false := beq_false_of_ne hnot.1
  have hb2 : (normalize s == "NO_REPLY".toList) = false := beq_false_of_ne hnot.2
  have hexp : isExplicitSilenceSentinel s = false := by
    unfold isExplicitSilenceSentinel
    simp only [hempty, Bool.false_eq_true, ↓reduceIte, hb1, hb2, Bool.or_false, Bool.and_false]
  simp [classifyReply, isSilentForEvent, hexp]

/-- Pure non-empty wrapper replies such as `"[]"` or `"()"` normalize to `[]` and are NEVER
    suppressed (matching `src/kernel/reply.rs:291-292`). -/
theorem pure_wrappers_never_suppressed (mode : TurnMode) (s : List Char)
    (hne : s ≠ [])
    (hwrap : ∀ c ∈ s, isWrapperChar c = true) :
    classifyReply mode s = .deliver s := by
  have hnorm : normalize s = [] := by
    unfold normalize trimSentinelWrappers trimMatches
    rw [trimLeft_of_all_true hwrap]
    rfl
  apply non_sentinel_never_suppressed mode s hne
  rw [hnorm]
  decide

/-- Code-vs-spec nuance documented from `src/kernel/reply.rs:170`:
    `'\t'` is NOT in `trim_sentinel_wrappers`, so a tab-padded wrapped sentinel such as
    ``"`\tSILENCE\t`"`` is NOT stripped to `"SILENCE"` and is delivered verbatim even on ambient turns. -/
theorem tab_inside_wrapper_nuance :
    normalize "`\tSILENCE\t`".toList = "\tSILENCE\t".toList ∧
    classifyReply .ambient "`\tSILENCE\t`".toList = .deliver "`\tSILENCE\t`".toList := by
  decide

end CookFormal.SilenceReply
