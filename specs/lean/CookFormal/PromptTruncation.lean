/-!
# CookFormal.PromptTruncation

Machine-checked formalization of Cook's bounded L0 hot-memory (`memory.md`) head+tail truncation,
grounded directly in `src/kernel/prompt.rs:14-16, 191-230`:
- `MAX_HOT_MEMORY_CHARS = 12_000`
- `HOT_MEMORY_HEAD_CHARS = 5_500`
- `HOT_MEMORY_TAIL_CHARS = 6_500`
- `format_hot_memory_window`

Proves BOTH:
1. Strict total-length boundedness (`≤ maxLen`), short-input identity, and non-overlapping exact
   head/tail preservation when the separator budget is accounted for (`headLen + sep.length + tailLen ≤ maxLen`).
2. Faithful modeling of Cook's exact `format_hot_memory_window` (including `min(head, max/2)`,
   `min(tail, max - headKeep)`, and inward newline snapping) plus a machine-checked witness theorem
   exposing the real-world code-vs-spec nuance: because `prompt.rs:199-229` sets `5_500 + 6_500 = 12_000`
   without subtracting the omission banner length, retained content is strictly `≤ 12_000`, while
   total rendered output is bounded by `maxChars + sep.length` and CAN exceed `12_000` by `sep.length`
   on newline-free inputs of length `> 12_000`.
-/

namespace CookFormal.PromptTruncation

/-- Exact constants from `src/kernel/prompt.rs:14-16`. -/
def COOK_MAX_HOT_MEMORY_CHARS : Nat := 12000
def COOK_HOT_MEMORY_HEAD_CHARS : Nat := 5500
def COOK_HOT_MEMORY_TAIL_CHARS : Nat := 6500

/-! ### Part 1: Separator-Budgeted Head+Tail Bounded Truncation -/

/-- Character-level head+tail bounded truncation with separator `sep`.
    When `s.length ≤ maxLen`, returns `s` verbatim.
    When `s.length > maxLen`, preserves the exact prefix of length `headLen` and exact suffix of
    length `tailLen`, separated by `sep`. -/
def truncateHeadTail (maxLen headLen tailLen : Nat) (sep : List Char) (s : List Char) : List Char :=
  if s.length ≤ maxLen then
    s
  else
    s.take headLen ++ sep ++ s.drop (s.length - tailLen)

/-- Output length is strictly `≤ maxLen` for ALL input lengths `n ∈ Nat`, provided
    `headLen + sep.length + tailLen ≤ maxLen`. -/
theorem truncate_length_bounded
    (maxLen headLen tailLen : Nat) (sep : List Char)
    (hbudget : headLen + sep.length + tailLen ≤ maxLen)
    (s : List Char) :
    (truncateHeadTail maxLen headLen tailLen sep s).length ≤ maxLen := by
  unfold truncateHeadTail
  by_cases hle : s.length ≤ maxLen
  · simp [hle]
  · simp only [hle, ↓reduceIte, List.length_append, List.length_take, List.length_drop]
    omega

/-- Short inputs (`s.length ≤ maxLen`) are preserved IDENTICALLY (character-for-character). -/
theorem truncate_preserves_short
    (maxLen headLen tailLen : Nat) (sep : List Char)
    (s : List Char) (hle : s.length ≤ maxLen) :
    truncateHeadTail maxLen headLen tailLen sep s = s := by
  unfold truncateHeadTail
  simp [hle]

private theorem take_append_exact {α : Type} (xs ys : List α) :
    (xs ++ ys).take xs.length = xs := by
  induction xs with
  | nil => simp
  | cons x xs ih => simp [ih]

private theorem drop_append_exact {α : Type} (xs ys : List α) :
    (xs ++ ys).drop xs.length = ys := by
  induction xs with
  | nil => simp
  | cons x xs ih => simp [ih]

/-- When truncated (`maxLen < s.length` and `headLen + sep.length + tailLen ≤ maxLen`):
    1. The exact prefix of length `headLen` is preserved at the start of the output.
    2. The exact suffix of length `tailLen` is preserved immediately after `head ++ sep`.
    3. The head index range `[0, headLen)` and tail index range `[s.length - tailLen, s.length)`
       are strictly non-overlapping (`headLen < s.length - tailLen`), with at least 1 character omitted. -/
theorem truncate_preserves_head_and_tail
    (maxLen headLen tailLen : Nat) (sep : List Char)
    (hbudget : headLen + sep.length + tailLen ≤ maxLen)
    (s : List Char) (hgt : maxLen < s.length) :
    (truncateHeadTail maxLen headLen tailLen sep s).take headLen = s.take headLen ∧
    (truncateHeadTail maxLen headLen tailLen sep s).drop (headLen + sep.length) =
      s.drop (s.length - tailLen) ∧
    headLen < s.length - tailLen := by
  have hnotle : ¬(s.length ≤ maxLen) := by omega
  have hheadLen : (s.take headLen).length = headLen := by
    rw [List.length_take]; omega
  have hpreLen : (s.take headLen ++ sep).length = headLen + sep.length := by
    rw [List.length_append, hheadLen]
  refine ⟨?_, ?_, ?_⟩
  · unfold truncateHeadTail
    simp only [hnotle, ↓reduceIte, List.append_assoc]
    conv => lhs; arg 1; rw [← hheadLen]
    exact take_append_exact (s.take headLen) (sep ++ s.drop (s.length - tailLen))
  · unfold truncateHeadTail
    simp only [hnotle, ↓reduceIte]
    rw [← hpreLen]
    exact drop_append_exact (s.take headLen ++ sep) (s.drop (s.length - tailLen))
  · omega

/-- Special case: with Cook's exact `5500 + 6500 = 12000` content budget (`sep = []`), retained
    head+tail content strictly satisfies `≤ 12000` for all input lengths. -/
theorem cook_content_budget_bounded (s : List Char) :
    (truncateHeadTail COOK_MAX_HOT_MEMORY_CHARS COOK_HOT_MEMORY_HEAD_CHARS
      COOK_HOT_MEMORY_TAIL_CHARS [] s).length ≤ COOK_MAX_HOT_MEMORY_CHARS := by
  apply truncate_length_bounded
  simp only [List.length_nil, COOK_MAX_HOT_MEMORY_CHARS, COOK_HOT_MEMORY_HEAD_CHARS,
    COOK_HOT_MEMORY_TAIL_CHARS]
  omega

/-! ### Part 2: Faithful `src/kernel/prompt.rs:191-230` (`format_hot_memory_window`) Model -/

/-- Find the index of the first occurrence of `target` in `xs`, if any. -/
def firstIndexOf? (target : Char) : List Char → Option Nat
  | [] => none
  | c :: cs =>
    if c == target then some 0
    else (firstIndexOf? target cs).map (· + 1)

/-- Find the index of the last occurrence of `target` in `xs`, if any. -/
def lastIndexOf? (target : Char) (xs : List Char) : Option Nat :=
  (firstIndexOf? target xs.reverse).map (fun i => xs.length - 1 - i)

theorem firstIndexOf?_lt {t : Char} :
    ∀ {xs : List Char} {i : Nat}, firstIndexOf? t xs = some i → i < xs.length
  | [], _, h => by simp [firstIndexOf?] at h
  | c :: cs, i, h => by
    unfold firstIndexOf? at h
    split at h
    · injection h with hi
      subst hi
      simp
    · cases hrec : firstIndexOf? t cs with
      | none => simp [hrec] at h
      | some j =>
        simp [hrec] at h
        subst h
        have hj := firstIndexOf?_lt hrec
        simp
        omega

/-- Exact mirror of `head_raw.rfind('\n').filter(|&nl| nl >= head_raw.len() / 2).map_or(head_raw, |nl| &head_raw[..nl])`
    (`src/kernel/prompt.rs:216-219`). -/
def snapHead (headRaw : List Char) : List Char :=
  match lastIndexOf? '\n' headRaw with
  | some nl => if nl ≥ headRaw.length / 2 then headRaw.take nl else headRaw
  | none => headRaw

/-- Exact mirror of `tail_raw.find('\n').filter(|&nl| nl <= tail_raw.len() / 2).map_or(tail_raw, |nl| &tail_raw[nl + 1..])`
    (`src/kernel/prompt.rs:220-223`). -/
def snapTail (tailRaw : List Char) : List Char :=
  match firstIndexOf? '\n' tailRaw with
  | some nl => if nl ≤ tailRaw.length / 2 then tailRaw.drop (nl + 1) else tailRaw
  | none => tailRaw

theorem snapHead_length_le (headRaw : List Char) :
    (snapHead headRaw).length ≤ headRaw.length := by
  unfold snapHead
  cases lastIndexOf? '\n' headRaw with
  | none => exact Nat.le_refl _
  | some nl =>
    dsimp only
    by_cases h : nl ≥ headRaw.length / 2
    · simp only [h, ↓reduceIte, List.length_take]; omega
    · simp only [h, ↓reduceIte]; exact Nat.le_refl _

theorem snapTail_length_le (tailRaw : List Char) :
    (snapTail tailRaw).length ≤ tailRaw.length := by
  unfold snapTail
  cases firstIndexOf? '\n' tailRaw with
  | none => exact Nat.le_refl _
  | some nl =>
    dsimp only
    by_cases h : nl ≤ tailRaw.length / 2
    · simp only [h, ↓reduceIte, List.length_drop]; omega
    · simp only [h, ↓reduceIte]; exact Nat.le_refl _

theorem snapHead_isPrefix (headRaw : List Char) :
    snapHead headRaw <+: headRaw := by
  unfold snapHead
  cases lastIndexOf? '\n' headRaw with
  | none => exact List.prefix_refl headRaw
  | some nl =>
    dsimp only
    by_cases h : nl ≥ headRaw.length / 2
    · simp only [h, ↓reduceIte]; exact List.take_prefix nl headRaw
    · simp only [h, ↓reduceIte]; exact List.prefix_refl headRaw

theorem snapTail_isSuffix (tailRaw : List Char) :
    snapTail tailRaw <:+ tailRaw := by
  unfold snapTail
  cases firstIndexOf? '\n' tailRaw with
  | none => exact List.suffix_refl tailRaw
  | some nl =>
    dsimp only
    by_cases h : nl ≤ tailRaw.length / 2
    · simp only [h, ↓reduceIte]; exact List.drop_suffix (nl + 1) tailRaw
    · simp only [h, ↓reduceIte]; exact List.suffix_refl tailRaw

/-- Faithful model of `format_hot_memory_window` (`src/kernel/prompt.rs:191-230`) where `sep`
    represents the omission marker string. -/
def cookFormatHotMemoryWindow
    (maxChars headChars tailChars : Nat) (sep : List Char) (s : List Char) : List Char :=
  if s.length ≤ maxChars then
    s
  else
    let headKeep := min headChars (maxChars / 2)
    let tailKeep := min tailChars (maxChars - headKeep)
    let tailStart := s.length - tailKeep
    if tailStart ≤ headKeep then
      s
    else
      let head := snapHead (s.take headKeep)
      let tail := snapTail (s.drop tailStart)
      head ++ sep ++ tail

/-- Cook's `format_hot_memory_window` preserves short inputs identically. -/
theorem cook_window_preserves_short
    (maxChars headChars tailChars : Nat) (sep : List Char)
    (s : List Char) (hle : s.length ≤ maxChars) :
    cookFormatHotMemoryWindow maxChars headChars tailChars sep s = s := by
  unfold cookFormatHotMemoryWindow
  simp [hle]

/-- In Cook's `format_hot_memory_window`, the retained head and tail character budgets ALWAYS satisfy
    `headKeep + tailKeep ≤ maxChars`, so for every truncated input (`maxChars < s.length`), the
    retained slices are strictly non-overlapping (`headKeep < s.length - tailKeep`) and the
    snapped head+tail content has total length `≤ maxChars`. -/
theorem cook_window_retained_content_bounded
    (maxChars headChars tailChars : Nat) (s : List Char) (hgt : maxChars < s.length) :
    let headKeep := min headChars (maxChars / 2)
    let tailKeep := min tailChars (maxChars - headKeep)
    headKeep < s.length - tailKeep ∧
    (snapHead (s.take headKeep)).length + (snapTail (s.drop (s.length - tailKeep))).length ≤
      maxChars := by
  dsimp only
  have h1 : (snapHead (s.take (min headChars (maxChars / 2)))).length ≤
      (s.take (min headChars (maxChars / 2))).length :=
    snapHead_length_le _
  have h2 : (snapTail (s.drop (s.length - min tailChars (maxChars - min headChars (maxChars / 2))))).length ≤
      (s.drop (s.length - min tailChars (maxChars - min headChars (maxChars / 2)))).length :=
    snapTail_length_le _
  rw [List.length_take] at h1
  rw [List.length_drop] at h2
  constructor <;> omega

/-- In Cook's `format_hot_memory_window`, the snapped head is ALWAYS a prefix of `s` and the
    snapped tail is ALWAYS a suffix of `s`. -/
theorem cook_window_preserves_prefix_and_suffix
    (maxChars headChars tailChars : Nat) (s : List Char) :
    let headKeep := min headChars (maxChars / 2)
    let tailKeep := min tailChars (maxChars - headKeep)
    snapHead (s.take headKeep) <+: s ∧
    snapTail (s.drop (s.length - tailKeep)) <:+ s :=
  ⟨(snapHead_isPrefix _).trans (List.take_prefix _ s),
   (snapTail_isSuffix _).trans (List.drop_suffix _ s)⟩

/-- Total rendered output length of Cook's exact `format_hot_memory_window` is ALWAYS bounded by
    `maxChars + sep.length` for ALL input lengths `n ∈ Nat`. -/
theorem cook_window_total_length_bounded
    (maxChars headChars tailChars : Nat) (sep : List Char) (s : List Char) :
    (cookFormatHotMemoryWindow maxChars headChars tailChars sep s).length ≤
      maxChars + sep.length := by
  unfold cookFormatHotMemoryWindow
  by_cases hle : s.length ≤ maxChars
  · simp only [hle, ↓reduceIte]; omega
  · simp only [hle, ↓reduceIte]
    have hgt : maxChars < s.length := by omega
    have ⟨hdisj, hret⟩ := cook_window_retained_content_bounded maxChars headChars tailChars s hgt
    have hnotov : ¬(s.length - min tailChars (maxChars - min headChars (maxChars / 2)) ≤
        min headChars (maxChars / 2)) := by omega
    simp only [hnotov, ↓reduceIte, List.length_append]
    omega

private theorem firstIndexOf?_replicate_ne {t c : Char} (hne : c ≠ t) :
    ∀ n : Nat, firstIndexOf? t (List.replicate n c) = none
  | 0 => rfl
  | n + 1 => by
    have hbeq : (c == t) = false := beq_false_of_ne hne
    simp [List.replicate_succ, firstIndexOf?, hbeq, firstIndexOf?_replicate_ne hne n]

/-- General parametric version of the unbudgeted separator nuance: whenever `headChars ≤ maxChars / 2`
    and `headChars + tailChars = maxChars`, a newline-free input of length `maxChars + 1` renders
    to length `maxChars + sep.length`, strictly exceeding `maxChars` for any non-empty separator `sep`. -/
theorem cook_window_unbudgeted_exceeds_max_general
    (maxChars headChars tailChars : Nat)
    (hhead : headChars ≤ maxChars / 2)
    (hsum : headChars + tailChars = maxChars)
    (sep : List Char) (hsep : 0 < sep.length) :
    let s := List.replicate (maxChars + 1) 'a'
    (cookFormatHotMemoryWindow maxChars headChars tailChars sep s).length =
      maxChars + sep.length ∧
    maxChars < (cookFormatHotMemoryWindow maxChars headChars tailChars sep s).length := by
  dsimp only
  have hne : ('a' : Char) ≠ '\n' := by decide
  have h1 : ¬(maxChars + 1 ≤ maxChars) := by omega
  have h2 : min headChars (maxChars / 2) = headChars := by omega
  have h3 : min tailChars (maxChars - headChars) = tailChars := by omega
  have h4 : maxChars + 1 - tailChars = headChars + 1 := by omega
  have h5 : ¬(headChars + 1 ≤ headChars) := by omega
  have htake : (List.replicate (maxChars + 1) 'a').take headChars = List.replicate headChars 'a' := by
    rw [List.take_replicate, show min headChars (maxChars + 1) = headChars by omega]
  have hdrop : (List.replicate (maxChars + 1) 'a').drop (headChars + 1) = List.replicate tailChars 'a' := by
    rw [List.drop_replicate, show maxChars + 1 - (headChars + 1) = tailChars by omega]
  have hsnapH : snapHead (List.replicate headChars 'a') = List.replicate headChars 'a' := by
    unfold snapHead lastIndexOf?
    rw [List.reverse_replicate, firstIndexOf?_replicate_ne hne headChars]
    rfl
  have hsnapT : snapTail (List.replicate tailChars 'a') = List.replicate tailChars 'a' := by
    unfold snapTail
    rw [firstIndexOf?_replicate_ne hne tailChars]
  have hres :
      cookFormatHotMemoryWindow maxChars headChars tailChars sep (List.replicate (maxChars + 1) 'a') =
      List.replicate headChars 'a' ++ sep ++ List.replicate tailChars 'a' := by
    unfold cookFormatHotMemoryWindow
    simp only [List.length_replicate, h1, h2, h3, h4, h5, ↓reduceIte]
    rw [htake, hdrop, hsnapH, hsnapT]
  rw [hres]
  simp only [List.length_append, List.length_replicate]
  omega

/-- **Code-vs-spec nuance theorem (`src/kernel/prompt.rs:14-16, 191-230`)**:
    With Cook's actual constants (`12000`, `5500`, `6500`), because `5500 + 6500 = 12000` leaves
    zero reserved budget for the omission marker `sep`, an input of `12001` `'a'` characters
    (no newlines) renders to length `12000 + sep.length`, strictly EXCEEDING `MAX_HOT_MEMORY_CHARS`
    whenever `sep` is non-empty! -/
theorem cook_window_unbudgeted_exceeds_max (sep : List Char) (hsep : 0 < sep.length) :
    let s := List.replicate (COOK_MAX_HOT_MEMORY_CHARS + 1) 'a'
    (cookFormatHotMemoryWindow COOK_MAX_HOT_MEMORY_CHARS COOK_HOT_MEMORY_HEAD_CHARS
      COOK_HOT_MEMORY_TAIL_CHARS sep s).length = COOK_MAX_HOT_MEMORY_CHARS + sep.length ∧
    COOK_MAX_HOT_MEMORY_CHARS <
      (cookFormatHotMemoryWindow COOK_MAX_HOT_MEMORY_CHARS COOK_HOT_MEMORY_HEAD_CHARS
        COOK_HOT_MEMORY_TAIL_CHARS sep s).length :=
  cook_window_unbudgeted_exceeds_max_general
    COOK_MAX_HOT_MEMORY_CHARS COOK_HOT_MEMORY_HEAD_CHARS COOK_HOT_MEMORY_TAIL_CHARS
    (by simp [COOK_MAX_HOT_MEMORY_CHARS, COOK_HOT_MEMORY_HEAD_CHARS])
    (by simp [COOK_MAX_HOT_MEMORY_CHARS, COOK_HOT_MEMORY_HEAD_CHARS, COOK_HOT_MEMORY_TAIL_CHARS])
    sep hsep

end CookFormal.PromptTruncation
