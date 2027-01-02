----------------------------- MODULE Layer0Promotion -----------------------------
(***************************************************************************)
(* Formal model of Cook's Layer 0 (`cook boot`) binary promotion,          *)
(* bin/current & bin/previous symlink management, PromoteMeta persistence, *)
(* crash windows, health verification (`READY` + `min_uptime`), rollback,  *)
(* and overlapping/stale promotion occurrences.                            *)
(*                                                                         *)
(* Grounded in:                                                            *)
(*   - src/boot/mod.rs:97-168  (promote_binary: stage, previous, current,  *)
(*                              then write_json_atomic(last-promote.json)) *)
(*   - src/boot/mod.rs:175-285 (run_bootloader supervisor & reload loop)   *)
(*   - src/boot/mod.rs:430-548 (mark_promotion_verified read-modify-write) *)
(*   - src/boot/mod.rs:598-660 (attempt_rollback & verified-release guard) *)
(*                                                                         *)
(* Constant REAL_CURRENT_CODE_WINDOW:                                      *)
(*   - FALSE: fixed protocol —                                             *)
(*       (1) bin/previous is updated only from a verified current version; *)
(*       (2) PromoteMeta is written BEFORE swapping bin/current;           *)
(*       (3) mark_promotion_verified checks occurrence CAS before writing; *)
(*       (4) rollback clears stale pending meta for the rolled-back bin.   *)
(*   - TRUE:  current Rust code at src/boot/mod.rs:141-162 & 444-545 —     *)
(*       (1) bin/previous unconditionally copies current (even unverified);*)
(*       (2) bin/current swaps BEFORE PromoteMeta is written (crash gap);  *)
(*       (3) mark_promotion_verified blindly overwrites last-promote.json  *)
(*           without CAS or lock, clobbering a concurrent newer promotion. *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Versions,                  \* {"v0", "v1", "v2"}
    InitVer,                   \* "v0" (initial verified healthy release)
    REAL_CURRENT_CODE_WINDOW   \* TRUE models current src/boot/mod.rs

VARIABLES
    staged,                    \* SUBSET Versions: binaries staged in bin/releases/
    healthyVer,                \* [Versions -> BOOLEAN]: true iff binary passes health gate
    verifiedVers,              \* SUBSET Versions: releases that passed health gate
    current,                   \* Versions: bin/current symlink target
    previous,                  \* Versions: bin/previous symlink target
    metaPresent,               \* BOOLEAN: state/last-promote.json exists
    metaRelease,               \* Versions: PromoteMeta.release_path
    metaOcc,                   \* 0..2: PromoteMeta.occurrence_id
    metaPending,               \* BOOLEAN: PromoteMeta.pending_verify
    nextOcc,                   \* 1..3: monotonic occurrence allocator
    promPhase,                 \* {"idle", "staged", "prev_updated", "mid"}
    promTarget,                \* Versions: candidate in promote_binary
    promOcc,                   \* 0..2: occurrence allocated by promote_binary
    childState,                \* {"stopped", "running", "ready", "verifying_read"}
    childBin,                  \* Versions: active_bin supervised by cook boot
    verifySnapRelease,         \* Versions: meta.release_path read at boot/mod.rs:444
    verifySnapOcc,             \* 0..2: meta.occurrence_id read at boot/mod.rs:444
    staleRetired,              \* BOOLEAN: latch when stale retirement clobbers newer meta
    unrecordedVerify           \* BOOLEAN: latch when promoted healthy bin lacked meta

vars == <<staged, healthyVer, verifiedVers, current, previous, metaPresent,
          metaRelease, metaOcc, metaPending, nextOcc, promPhase, promTarget,
          promOcc, childState, childBin, verifySnapRelease, verifySnapOcc,
          staleRetired, unrecordedVerify>>

TypeOK ==
    /\ staged \subseteq Versions
    /\ healthyVer \in [Versions -> BOOLEAN]
    /\ verifiedVers \subseteq staged
    /\ current \in Versions
    /\ previous \in Versions
    /\ metaPresent \in BOOLEAN
    /\ metaRelease \in Versions
    /\ metaOcc \in 0..2
    /\ metaPending \in BOOLEAN
    /\ nextOcc \in 1..3
    /\ promPhase \in {"idle", "staged", "prev_updated", "mid"}
    /\ promTarget \in Versions
    /\ promOcc \in 0..2
    /\ childState \in {"stopped", "running", "ready", "verifying_read"}
    /\ childBin \in Versions
    /\ verifySnapRelease \in Versions
    /\ verifySnapOcc \in 0..2
    /\ staleRetired \in BOOLEAN
    /\ unrecordedVerify \in BOOLEAN

Init ==
    /\ staged = {InitVer}
    /\ healthyVer \in {f \in [Versions -> BOOLEAN] : f[InitVer] = TRUE}
    /\ verifiedVers = {InitVer}
    /\ current = InitVer
    /\ previous = InitVer
    /\ metaPresent = FALSE
    /\ metaRelease = InitVer
    /\ metaOcc = 0
    /\ metaPending = FALSE
    /\ nextOcc = 1
    /\ promPhase = "idle"
    /\ promTarget = InitVer
    /\ promOcc = 0
    /\ childState = "running"
    /\ childBin = InitVer
    /\ verifySnapRelease = InitVer
    /\ verifySnapOcc = 0
    /\ staleRetired = FALSE
    /\ unrecordedVerify = FALSE

(* boot/mod.rs:116-139 — Stage a new candidate release into bin/releases/.
   In REAL_CURRENT_CODE_WINDOW=FALSE: refuse overlapping promotion while an
   unverified current release is still awaiting verification/rollback.
   In REAL_CURRENT_CODE_WINDOW=TRUE:  no pending-promotion gate (current code). *)
PromoteStage(v) ==
    /\ promPhase = "idle"
    /\ v \in Versions \ staged
    /\ nextOcc <= 2
    /\ (REAL_CURRENT_CODE_WINDOW \/ ~(metaPresent /\ metaPending /\ metaRelease = current))
    /\ staged' = staged \cup {v}
    /\ promTarget' = v
    /\ promOcc' = nextOcc
    /\ nextOcc' = nextOcc + 1
    /\ promPhase' = "staged"
    /\ UNCHANGED <<healthyVer, verifiedVers, current, previous, metaPresent,
                   metaRelease, metaOcc, metaPending, childState, childBin,
                   verifySnapRelease, verifySnapOcc, staleRetired,
                   unrecordedVerify>>

(* boot/mod.rs:141-144 — Save bin/previous before activating candidate.
   In REAL_CURRENT_CODE_WINDOW=TRUE, overwrites previous even if current is unverified.
   In REAL_CURRENT_CODE_WINDOW=FALSE, preserves verified previous until current verifies. *)
PromoteSavePrevious ==
    /\ promPhase = "staged"
    /\ previous' = IF REAL_CURRENT_CODE_WINDOW \/ (current \in verifiedVers)
                   THEN current
                   ELSE previous
    /\ promPhase' = "prev_updated"
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, current, metaPresent,
                   metaRelease, metaOcc, metaPending, nextOcc, promTarget,
                   promOcc, childState, childBin, verifySnapRelease,
                   verifySnapOcc, staleRetired, unrecordedVerify>>

(* boot/mod.rs:145 vs 151 — Step 1 of commit:
   In REAL_CURRENT_CODE_WINDOW=TRUE: swaps bin/current BEFORE writing PromoteMeta.
   In REAL_CURRENT_CODE_WINDOW=FALSE: writes PromoteMeta BEFORE swapping bin/current. *)
PromoteCommitStep1 ==
    /\ promPhase = "prev_updated"
    /\ IF REAL_CURRENT_CODE_WINDOW THEN
           /\ current' = promTarget
           /\ UNCHANGED <<metaPresent, metaRelease, metaOcc, metaPending>>
       ELSE
           /\ metaPresent' = TRUE
           /\ metaRelease' = promTarget
           /\ metaOcc' = promOcc
           /\ metaPending' = TRUE
           /\ UNCHANGED current
    /\ promPhase' = "mid"
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, previous, nextOcc,
                   promTarget, promOcc, childState, childBin,
                   verifySnapRelease, verifySnapOcc, staleRetired,
                   unrecordedVerify>>

(* boot/mod.rs:151 vs 145 — Step 2 of commit: completes the promotion pair. *)
PromoteCommitStep2 ==
    /\ promPhase = "mid"
    /\ IF REAL_CURRENT_CODE_WINDOW THEN
           /\ metaPresent' = TRUE
           /\ metaRelease' = promTarget
           /\ metaOcc' = promOcc
           /\ metaPending' = TRUE
           /\ UNCHANGED current
       ELSE
           /\ current' = promTarget
           /\ UNCHANGED <<metaPresent, metaRelease, metaOcc, metaPending>>
    /\ promPhase' = "idle"
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, previous, nextOcc,
                   promTarget, promOcc, childState, childBin,
                   verifySnapRelease, verifySnapOcc, staleRetired,
                   unrecordedVerify>>

(* Crash of the process running promote_binary between filesystem operations. *)
PromoteCrash ==
    /\ promPhase \in {"staged", "prev_updated", "mid"}
    /\ promPhase' = "idle"
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, current, previous,
                   metaPresent, metaRelease, metaOcc, metaPending, nextOcc,
                   promTarget, promOcc, childState, childBin,
                   verifySnapRelease, verifySnapOcc, staleRetired,
                   unrecordedVerify>>

(* boot/mod.rs:195-215 — Supervisor spawns active bin/current child. *)
BootSpawn ==
    /\ childState = "stopped"
    /\ childBin' = current
    /\ childState' = "running"
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, current, previous,
                   metaPresent, metaRelease, metaOcc, metaPending, nextOcc,
                   promPhase, promTarget, promOcc, verifySnapRelease,
                   verifySnapOcc, staleRetired, unrecordedVerify>>

(* boot/mod.rs:248-260 — Healthy child reaches READY + min_uptime. *)
ChildPassHealthGate ==
    /\ childState = "running"
    /\ healthyVer[childBin] = TRUE
    /\ childBin \notin verifiedVers
    /\ childState' = "ready"
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, current, previous,
                   metaPresent, metaRelease, metaOcc, metaPending, nextOcc,
                   promPhase, promTarget, promOcc, childBin,
                   verifySnapRelease, verifySnapOcc, staleRetired,
                   unrecordedVerify>>

(* boot/mod.rs:444-467 — mark_promotion_verified reads state/last-promote.json. *)
VerifyReadMeta ==
    /\ childState = "ready"
    /\ IF metaPresent /\ metaPending /\ metaRelease = childBin THEN
           /\ verifySnapRelease' = metaRelease
           /\ verifySnapOcc' = metaOcc
           /\ childState' = "verifying_read"
           /\ UNCHANGED unrecordedVerify
       ELSE
           \* A promoted unverified release passed health check, yet PromoteMeta
           \* does not record it (crash between swap & meta write, or clobbered meta).
           /\ unrecordedVerify' = (unrecordedVerify \/ (childBin \notin verifiedVers))
           /\ childState' = "running"
           /\ UNCHANGED <<verifySnapRelease, verifySnapOcc>>
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, current, previous,
                   metaPresent, metaRelease, metaOcc, metaPending, nextOcc,
                   promPhase, promTarget, promOcc, childBin, staleRetired>>

(* boot/mod.rs:537-545 — mark_promotion_verified writes retired PromoteMeta.
   In REAL_CURRENT_CODE_WINDOW=TRUE: blind write_json_atomic without CAS/lock
   clobbers any newer promotion written concurrently after VerifyReadMeta.
   In REAL_CURRENT_CODE_WINDOW=FALSE: CAS verifies metaOcc = verifySnapOcc. *)
VerifyWriteRetire ==
    /\ childState = "verifying_read"
    /\ verifiedVers' = verifiedVers \cup {verifySnapRelease}
    /\ childState' = "running"
    /\ IF REAL_CURRENT_CODE_WINDOW THEN
           /\ staleRetired' = (staleRetired \/ (metaPresent /\ metaOcc > verifySnapOcc))
           /\ metaPresent' = TRUE
           /\ metaRelease' = verifySnapRelease
           /\ metaOcc' = verifySnapOcc
           /\ metaPending' = FALSE
       ELSE
           /\ UNCHANGED staleRetired
           /\ IF metaPresent /\ metaOcc = verifySnapOcc
                 /\ metaRelease = verifySnapRelease /\ metaPending THEN
                  /\ metaPending' = FALSE
                  /\ UNCHANGED <<metaPresent, metaRelease, metaOcc>>
              ELSE
                  UNCHANGED <<metaPresent, metaRelease, metaOcc, metaPending>>
    /\ UNCHANGED <<staged, healthyVer, current, previous, nextOcc, promPhase,
                   promTarget, promOcc, childBin, verifySnapRelease,
                   verifySnapOcc, unrecordedVerify>>

(* boot/mod.rs:235-278 & 598-660 — Broken child fails READY or crashes early ->
   attempt_rollback swaps bin/current back to bin/previous. *)
ChildFailAndRollback ==
    /\ childState = "running"
    /\ healthyVer[childBin] = FALSE
    /\ childState' = "stopped"
    /\ LET verifiedGuard == metaPresent /\ metaRelease = childBin /\ ~metaPending
       IN IF ~verifiedGuard /\ previous # childBin THEN
              /\ current' = previous
              /\ IF ~REAL_CURRENT_CODE_WINDOW /\ metaPresent /\ metaRelease = childBin THEN
                     /\ metaPending' = FALSE
                     /\ metaRelease' = previous
                 ELSE
                     UNCHANGED <<metaPending, metaRelease>>
          ELSE
              UNCHANGED <<current, metaPending, metaRelease>>
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, previous, metaPresent,
                   metaOcc, nextOcc, promPhase, promTarget, promOcc, childBin,
                   verifySnapRelease, verifySnapOcc, staleRetired,
                   unrecordedVerify>>

(* boot/mod.rs:598-612 — Routine reload transient hiccup on an already-healthy
   verified release: attempt_rollback must NOT downgrade it to obsolete previous. *)
ChildTransientReloadHiccup ==
    /\ childState = "running"
    /\ healthyVer[childBin] = TRUE
    /\ childBin \in verifiedVers
    /\ childBin = current
    /\ childState' = "stopped"
    /\ LET verifiedGuard == metaPresent /\ metaRelease = childBin /\ ~metaPending
       IN IF ~verifiedGuard /\ previous # childBin THEN
              current' = previous
          ELSE
              UNCHANGED current
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, previous, metaPresent,
                   metaRelease, metaOcc, metaPending, nextOcc, promPhase,
                   promTarget, promOcc, childBin, verifySnapRelease,
                   verifySnapOcc, staleRetired, unrecordedVerify>>

(* boot/mod.rs:256-259 — Graceful reload (`cook ctl reload`) respawns bin/current. *)
GracefulReload ==
    /\ childState = "running"
    /\ current # childBin
    /\ childState' = "stopped"
    /\ UNCHANGED <<staged, healthyVer, verifiedVers, current, previous,
                   metaPresent, metaRelease, metaOcc, metaPending, nextOcc,
                   promPhase, promTarget, promOcc, childBin,
                   verifySnapRelease, verifySnapOcc, staleRetired,
                   unrecordedVerify>>

Next ==
    \/ \E v \in Versions : PromoteStage(v)
    \/ PromoteSavePrevious
    \/ PromoteCommitStep1
    \/ PromoteCommitStep2
    \/ PromoteCrash
    \/ BootSpawn
    \/ ChildPassHealthGate
    \/ VerifyReadMeta
    \/ VerifyWriteRetire
    \/ ChildFailAndRollback
    \/ ChildTransientReloadHiccup
    \/ GracefulReload

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Safety Invariants                                                       *)
(***************************************************************************)

(* 1. bin/current and bin/previous always reference valid staged binaries,
      and at least one of {current, previous} is always a healthy verified release. *)
AlwaysBootableValidVersion ==
    /\ current \in staged
    /\ previous \in staged
    /\ ( (current \in verifiedVers /\ healthyVer[current])
         \/ (previous \in verifiedVers /\ healthyVer[previous]) )

(* 2. Stale verification retirement of an older occurrence never overwrites
      or retires a newer promotion's metadata. *)
NoStaleRetirementOfNewerPromotion ==
    ~staleRetired

(* 3. Every crash or failed promotion converges cleanly to a verified healthy
      version, and no promoted healthy release can go unrecorded in PromoteMeta. *)
CrashConvergesToVerifiedVersion ==
    /\ ~unrecordedVerify
    /\ (~healthyVer[current] => (previous \in verifiedVers /\ healthyVer[previous]))

=============================================================================
