----------------------------- MODULE RecurringTimer -----------------------------
(***************************************************************************)
(* Formal model of Cook's recurring timer store: occurrence creation,      *)
(* locked claim, locked finish-and-schedule-successor, locked cancel,      *)
(* kernel crash between successor write and claim unlink, and startup      *)
(* abandoned-claim recovery (`recover_abandoned_claims`).                  *)
(*                                                                         *)
(* Grounded in:                                                            *)
(*   - src/store/spools.rs:1120-1180 (schedule_with_interval)              *)
(*   - src/store/spools.rs:1215-1266 (recover_abandoned_claims — UNLOCKED) *)
(*   - src/store/spools.rs:1270-1290 (with_lock: flock .timers.lock)       *)
(*   - src/store/spools.rs:1300-1315 (claim — locked)                      *)
(*   - src/store/spools.rs:1327-1367 (finish_fired — locked)               *)
(*   - src/store/spools.rs:1388-1448 (cancel — locked)                     *)
(*   - src/kernel/mod.rs:88          (startup recover_abandoned_claims)    *)
(*                                                                         *)
(* Constant REAL_CURRENT_CODE_WINDOW:                                      *)
(*   - FALSE: fixed protocol — recover_abandoned_claims acquires           *)
(*            .timers.lock (with_lock), serializing cleanly with cancel.   *)
(*   - TRUE:  current Rust code at src/store/spools.rs:1215-1266 —         *)
(*            recover_abandoned_claims runs WITHOUT .timers.lock and can   *)
(*            interleave with a concurrent `cook ctl timers cancel`        *)
(*            between unlinking successor T2 and unlinking .claiming-T1.   *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    MAX_SLOT,                  \* Bound on recurring occurrence slots (e.g., 3)
    REAL_CURRENT_CODE_WINDOW   \* TRUE models unlocked src/store/spools.rs:1215-1266

VARIABLES
    activeFiles,               \* SUBSET (1..MAX_SLOT): <slot>-id.json on disk
    claimFiles,                \* SUBSET (1..MAX_SLOT): .claiming-*-<slot>-id.json
    cancelledAck,              \* BOOLEAN: cancel(id) returned Ok(true)
    lockHeldBy,                \* {"none", "worker", "cancel", "recover"}: .timers.lock
    workerAlive,               \* BOOLEAN: FALSE after kernel crash until recovery finishes
    workerPhase,               \* {"idle", "claimed", "wrote_succ"}
    workerSlot,                \* 0..MAX_SLOT: currently claimed occurrence slot
    cancelPhase,               \* {"idle", "scanning", "done"}
    cancelSnapActive,          \* SUBSET (1..MAX_SLOT): cancel's read_dir active snapshot
    cancelSnapClaim,           \* SUBSET (1..MAX_SLOT): cancel's read_dir claim snapshot
    cancelRemovedAny,          \* BOOLEAN: cancel's local `removed` accumulator
    recoverPhase,              \* {"idle", "scanned"}
    recoverMaxActive,          \* 0..MAX_SLOT: active_max_fire snapshot at spools.rs:1220
    recoverSnapClaim,          \* SUBSET (1..MAX_SLOT): recover's read_dir claim snapshot
    successorsWritten          \* [1..MAX_SLOT -> 0..2]: count of successors written per slot

vars == <<activeFiles, claimFiles, cancelledAck, lockHeldBy, workerAlive,
          workerPhase, workerSlot, cancelPhase, cancelSnapActive,
          cancelSnapClaim, cancelRemovedAny, recoverPhase, recoverMaxActive,
          recoverSnapClaim, successorsWritten>>

Slots == 1..MAX_SLOT

MaxOfSet(S) ==
    IF S = {} THEN 0
    ELSE CHOOSE m \in S : \A x \in S : m >= x

TypeOK ==
    /\ activeFiles \subseteq Slots
    /\ claimFiles \subseteq Slots
    /\ cancelledAck \in BOOLEAN
    /\ lockHeldBy \in {"none", "worker", "cancel", "recover"}
    /\ workerAlive \in BOOLEAN
    /\ workerPhase \in {"idle", "claimed", "wrote_succ"}
    /\ workerSlot \in 0..MAX_SLOT
    /\ cancelPhase \in {"idle", "scanning", "done"}
    /\ cancelSnapActive \subseteq Slots
    /\ cancelSnapClaim \subseteq Slots
    /\ cancelRemovedAny \in BOOLEAN
    /\ recoverPhase \in {"idle", "scanned"}
    /\ recoverMaxActive \in 0..MAX_SLOT
    /\ recoverSnapClaim \subseteq Slots
    /\ successorsWritten \in [Slots -> 0..2]

Init ==
    /\ activeFiles = {1}
    /\ claimFiles = {}
    /\ cancelledAck = FALSE
    /\ lockHeldBy = "none"
    /\ workerAlive = TRUE
    /\ workerPhase = "idle"
    /\ workerSlot = 0
    /\ cancelPhase = "idle"
    /\ cancelSnapActive = {}
    /\ cancelSnapClaim = {}
    /\ cancelRemovedAny = FALSE
    /\ recoverPhase = "idle"
    /\ recoverMaxActive = 0
    /\ recoverSnapClaim = {}
    /\ successorsWritten = [s \in Slots |-> 0]

(* spools.rs:1300-1315 — Locked atomic rename from <slot>-id.json to .claiming-*. *)
WorkerClaim(s) ==
    /\ workerAlive
    /\ workerPhase = "idle"
    /\ lockHeldBy = "none"
    /\ s \in activeFiles
    /\ activeFiles' = activeFiles \ {s}
    /\ claimFiles' = claimFiles \cup {s}
    /\ workerPhase' = "claimed"
    /\ workerSlot' = s
    /\ UNCHANGED <<cancelledAck, lockHeldBy, workerAlive, cancelPhase,
                   cancelSnapActive, cancelSnapClaim, cancelRemovedAny,
                   recoverPhase, recoverMaxActive, recoverSnapClaim,
                   successorsWritten>>

(* spools.rs:1327-1354 — Locked finish_fired step 1: check claim exists,
   write next recurring occurrence file, keeping .timers.lock until unlink. *)
WorkerFinishWriteSucc ==
    /\ workerAlive
    /\ workerPhase = "claimed"
    /\ lockHeldBy = "none"
    /\ IF workerSlot \notin claimFiles THEN
           \* Cancelled while in flight (spools.rs:1331): abort without rescheduling.
           /\ workerPhase' = "idle"
           /\ workerSlot' = 0
           /\ UNCHANGED <<activeFiles, claimFiles, lockHeldBy, successorsWritten>>
       ELSE IF workerSlot < MAX_SLOT THEN
           /\ lockHeldBy' = "worker"
           /\ activeFiles' = activeFiles \cup {workerSlot + 1}
           /\ successorsWritten' =
                [successorsWritten EXCEPT ![workerSlot] = IF @ < 2 THEN @ + 1 ELSE 2]
           /\ workerPhase' = "wrote_succ"
           /\ UNCHANGED <<claimFiles, workerSlot>>
       ELSE
           \* Terminal bounded slot reached: unlink claim cleanly.
           /\ claimFiles' = claimFiles \ {workerSlot}
           /\ workerPhase' = "idle"
           /\ workerSlot' = 0
           /\ UNCHANGED <<activeFiles, lockHeldBy, successorsWritten>>
    /\ UNCHANGED <<cancelledAck, workerAlive, cancelPhase, cancelSnapActive,
                   cancelSnapClaim, cancelRemovedAny, recoverPhase,
                   recoverMaxActive, recoverSnapClaim>>

(* spools.rs:1355-1366 — Locked finish_fired step 2: remove claimed predecessor
   and release .timers.lock. *)
WorkerFinishUnlinkClaim ==
    /\ workerAlive
    /\ workerPhase = "wrote_succ"
    /\ lockHeldBy = "worker"
    /\ claimFiles' = claimFiles \ {workerSlot}
    /\ lockHeldBy' = "none"
    /\ workerPhase' = "idle"
    /\ workerSlot' = 0
    /\ UNCHANGED <<activeFiles, cancelledAck, workerAlive, cancelPhase,
                   cancelSnapActive, cancelSnapClaim, cancelRemovedAny,
                   recoverPhase, recoverMaxActive, recoverSnapClaim,
                   successorsWritten>>

(* Kernel process crashes while holding a claim or right after writing successor
   before unlinking .claiming-*; OS releases flock automatically. *)
WorkerCrash ==
    /\ workerAlive
    /\ workerPhase \in {"claimed", "wrote_succ"}
    /\ workerAlive' = FALSE
    /\ workerPhase' = "idle"
    /\ workerSlot' = 0
    /\ lockHeldBy' = IF lockHeldBy = "worker" THEN "none" ELSE lockHeldBy
    /\ UNCHANGED <<activeFiles, claimFiles, cancelledAck, cancelPhase,
                   cancelSnapActive, cancelSnapClaim, cancelRemovedAny,
                   recoverPhase, recoverMaxActive, recoverSnapClaim,
                   successorsWritten>>

(* spools.rs:1388-1400 — CLI `cook ctl timers cancel` acquires .timers.lock
   and snapshots directory entries via fs::read_dir. *)
CancelStart ==
    /\ cancelPhase = "idle"
    /\ lockHeldBy = "none"
    /\ lockHeldBy' = "cancel"
    /\ cancelSnapActive' = activeFiles
    /\ cancelSnapClaim' = claimFiles
    /\ cancelRemovedAny' = FALSE
    /\ cancelPhase' = "scanning"
    /\ UNCHANGED <<activeFiles, claimFiles, cancelledAck, workerAlive,
                   workerPhase, workerSlot, recoverPhase, recoverMaxActive,
                   recoverSnapClaim, successorsWritten>>

(* spools.rs:1433-1435 — Cancel removes one active file from its read_dir snapshot. *)
CancelRemoveActive(s) ==
    /\ cancelPhase = "scanning"
    /\ s \in cancelSnapActive
    /\ cancelSnapActive' = cancelSnapActive \ {s}
    /\ IF s \in activeFiles THEN
           /\ activeFiles' = activeFiles \ {s}
           /\ cancelRemovedAny' = TRUE
       ELSE
           /\ UNCHANGED <<activeFiles, cancelRemovedAny>>
    /\ UNCHANGED <<claimFiles, cancelledAck, lockHeldBy, workerAlive,
                   workerPhase, workerSlot, cancelPhase, cancelSnapClaim,
                   recoverPhase, recoverMaxActive, recoverSnapClaim,
                   successorsWritten>>

(* spools.rs:1433-1435 — Cancel removes one .claiming-* file from its snapshot. *)
CancelRemoveClaim(s) ==
    /\ cancelPhase = "scanning"
    /\ s \in cancelSnapClaim
    /\ cancelSnapClaim' = cancelSnapClaim \ {s}
    /\ IF s \in claimFiles THEN
           /\ claimFiles' = claimFiles \ {s}
           /\ cancelRemovedAny' = TRUE
       ELSE
           /\ UNCHANGED <<claimFiles, cancelRemovedAny>>
    /\ UNCHANGED <<activeFiles, cancelledAck, lockHeldBy, workerAlive,
                   workerPhase, workerSlot, cancelPhase, cancelSnapActive,
                   recoverPhase, recoverMaxActive, recoverSnapClaim,
                   successorsWritten>>

(* spools.rs:1445 — Cancel releases .timers.lock and returns Ok(removed). *)
CancelFinish ==
    /\ cancelPhase = "scanning"
    /\ cancelSnapActive = {}
    /\ cancelSnapClaim = {}
    /\ lockHeldBy' = "none"
    /\ cancelledAck' = cancelRemovedAny
    /\ cancelPhase' = "done"
    /\ UNCHANGED <<activeFiles, claimFiles, workerAlive, workerPhase,
                   workerSlot, cancelSnapActive, cancelSnapClaim,
                   cancelRemovedAny, recoverPhase, recoverMaxActive,
                   recoverSnapClaim, successorsWritten>>

(* kernel/mod.rs:88 & spools.rs:1215-1230 — Restarting kernel runs
   recover_abandoned_claims().
   In REAL_CURRENT_CODE_WINDOW=FALSE: acquires .timers.lock first.
   In REAL_CURRENT_CODE_WINDOW=TRUE:  UNLOCKED (ignores .timers.lock!). *)
RecoverStart ==
    /\ ~workerAlive
    /\ recoverPhase = "idle"
    /\ IF REAL_CURRENT_CODE_WINDOW THEN
           UNCHANGED lockHeldBy
       ELSE
           /\ lockHeldBy = "none"
           /\ lockHeldBy' = "recover"
    /\ recoverMaxActive' = MaxOfSet(activeFiles)
    /\ recoverSnapClaim' = claimFiles
    /\ recoverPhase' = "scanned"
    /\ UNCHANGED <<activeFiles, claimFiles, cancelledAck, workerAlive,
                   workerPhase, workerSlot, cancelPhase, cancelSnapActive,
                   cancelSnapClaim, cancelRemovedAny, successorsWritten>>

(* spools.rs:1249-1264 — Process one .claiming-* file: drop if newer active
   successor was seen, else rename back to active <slot>-id.json. *)
RecoverProcessClaim(s) ==
    /\ recoverPhase = "scanned"
    /\ s \in recoverSnapClaim
    /\ recoverSnapClaim' = recoverSnapClaim \ {s}
    /\ IF s \in claimFiles THEN
           IF recoverMaxActive > s THEN
               /\ claimFiles' = claimFiles \ {s}
               /\ UNCHANGED activeFiles
           ELSE IF s \notin activeFiles THEN
               /\ claimFiles' = claimFiles \ {s}
               /\ activeFiles' = activeFiles \cup {s}
           ELSE
               UNCHANGED <<activeFiles, claimFiles>>
       ELSE
           UNCHANGED <<activeFiles, claimFiles>>
    /\ UNCHANGED <<cancelledAck, lockHeldBy, workerAlive, workerPhase,
                   workerSlot, cancelPhase, cancelSnapActive, cancelSnapClaim,
                   cancelRemovedAny, recoverPhase, recoverMaxActive,
                   successorsWritten>>

(* Finish startup recovery and resume kernel worker loop. *)
RecoverFinish ==
    /\ recoverPhase = "scanned"
    /\ recoverSnapClaim = {}
    /\ recoverPhase' = "idle"
    /\ workerAlive' = TRUE
    /\ lockHeldBy' = IF lockHeldBy = "recover" THEN "none" ELSE lockHeldBy
    /\ UNCHANGED <<activeFiles, claimFiles, cancelledAck, workerPhase,
                   workerSlot, cancelPhase, cancelSnapActive, cancelSnapClaim,
                   cancelRemovedAny, recoverMaxActive, recoverSnapClaim,
                   successorsWritten>>

Next ==
    \/ \E s \in Slots :
        \/ WorkerClaim(s)
        \/ CancelRemoveActive(s)
        \/ CancelRemoveClaim(s)
        \/ RecoverProcessClaim(s)
    \/ WorkerFinishWriteSucc
    \/ WorkerFinishUnlinkClaim
    \/ WorkerCrash
    \/ CancelStart
    \/ CancelFinish
    \/ RecoverStart
    \/ RecoverFinish

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Safety Invariants                                                       *)
(***************************************************************************)

(* 1. Once cancel(id) has returned Ok(true), no active or claimed file for
      that recurring timer may exist on disk (no resurrection after cancel). *)
NoResurrectionAfterCancel ==
    cancelledAck => (activeFiles = {} /\ claimFiles = {})

(* 2. Every occurrence produces at most one successor, and at most one active
      pending file for the recurring timer may coexist on disk. *)
AtMostOneSuccessorPerOccurrence ==
    /\ \A s \in Slots : successorsWritten[s] <= 1
    /\ Cardinality(activeFiles) <= 1

=============================================================================
