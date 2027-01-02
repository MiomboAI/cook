----------------------------- MODULE RallyProtocol -----------------------------
(***************************************************************************)
(* Formal model of Rally's distributed peer-to-worker dispatch protocol:   *)
(*   - Idempotent intake & shared-work deduplication                       *)
(*   - Monotonic attempt generation fencing (SQLite BEGIN IMMEDIATE)       *)
(*   - Reassignment release-before-admission (`state='moved'` -> confirm)  *)
(*   - Expiring two-party desk handover offers (`offered <= now < +TTL`)   *)
(*   - One-use O_EXCL execution permit binding (`prepare -> consume ->     *)
(*     enter`) across network drops and worker crashes                     *)
(*                                                                         *)
(* Grounded in /root/projects/rally/Rally/tools/dispatcher/:               *)
(*   - intake.py:194-239       (submit idempotency, withdrawal fencing)    *)
(*   - shared_work.py:67-96    (work_id match & shared_retry)              *)
(*   - store.py:213-364        (reserve, current, claim, finish, cancel)   *)
(*   - reassignment.py:10-100  (release, confirm, approved)                *)
(*   - handover.py:105-166     (offer, accept with LIFETIME, revoke)       *)
(*   - permit.py:100-184       (O_EXCL approved/claimed/sandbox/entered)   *)
(*                                                                         *)
(* Constant BUGGY_MODE:                                                    *)
(*   - FALSE: faithfully models Rally's actual Python implementation       *)
(*            (all three invariants hold across 100% of reachable states). *)
(*   - TRUE:  seeds omitted guards (unconfirmed reassignment adoption &    *)
(*            accepting expired handover offers) to verify non-vacuity.    *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,       \* {"w1", "w2"}
    Desks,         \* {"d1", "d2"}
    InitWorker,    \* "w1"
    InitDesk,      \* "d1"
    MAX_GEN,       \* 2
    MAX_TIME,      \* 3 (handover LIFETIME = 1)
    BUGGY_MODE     \* FALSE = real Rally protocol; TRUE = seeded defect probe

VARIABLES
    submitted,          \* BOOLEAN: initial intake committed on InitWorker
    taskState,          \* [Workers -> TaskStates]
    taskGen,            \* [Workers -> 0..MAX_GEN]
    releasedTo,         \* [Workers -> Workers \cup {"none"}]
    adoptedFrom,        \* [Workers -> Workers \cup {"none"}]
    attemptActive,      \* [Workers -> 0..MAX_GEN]
    permitPhase,        \* [Workers -> {"none", "prepared", "claimed", "entered"}]
    permitGen,          \* [Workers -> 0..MAX_GEN]
    permitEnteredGens,  \* [Workers -> SUBSET (1..MAX_GEN)]
    succeededCount,     \* 0..2
    deskOwner,          \* Desks: current managing desk for the task group
    ownerVer,           \* 0..4: monotonic ownership version
    offerState,         \* {"none", "pending", "accepted", "revoked"}
    offerRecipient,     \* Desks \cup {"none"}
    offerTime,          \* 0..MAX_TIME
    clock,              \* 0..MAX_TIME
    acceptedExpired     \* BOOLEAN: latch if an expired handover offer committed

vars == <<submitted, taskState, taskGen, releasedTo, adoptedFrom,
          attemptActive, permitPhase, permitGen, permitEnteredGens,
          succeededCount, deskOwner, ownerVer, offerState, offerRecipient,
          offerTime, clock, acceptedExpired>>

TaskStates == {"absent", "queued", "running", "moved", "succeeded",
               "failed", "cancelled", "held"}

LIFETIME == 1

TypeOK ==
    /\ submitted \in BOOLEAN
    /\ taskState \in [Workers -> TaskStates]
    /\ taskGen \in [Workers -> 0..MAX_GEN]
    /\ releasedTo \in [Workers -> Workers \cup {"none"}]
    /\ adoptedFrom \in [Workers -> Workers \cup {"none"}]
    /\ attemptActive \in [Workers -> 0..MAX_GEN]
    /\ permitPhase \in [Workers -> {"none", "prepared", "claimed", "entered"}]
    /\ permitGen \in [Workers -> 0..MAX_GEN]
    /\ permitEnteredGens \in [Workers -> SUBSET (1..MAX_GEN)]
    /\ succeededCount \in 0..2
    /\ deskOwner \in Desks
    /\ ownerVer \in 0..4
    /\ offerState \in {"none", "pending", "accepted", "revoked"}
    /\ offerRecipient \in Desks \cup {"none"}
    /\ offerTime \in 0..MAX_TIME
    /\ clock \in 0..MAX_TIME
    /\ acceptedExpired \in BOOLEAN

Init ==
    /\ submitted = FALSE
    /\ taskState = [w \in Workers |-> "absent"]
    /\ taskGen = [w \in Workers |-> 0]
    /\ releasedTo = [w \in Workers |-> "none"]
    /\ adoptedFrom = [w \in Workers |-> "none"]
    /\ attemptActive = [w \in Workers |-> 0]
    /\ permitPhase = [w \in Workers |-> "none"]
    /\ permitGen = [w \in Workers |-> 0]
    /\ permitEnteredGens = [w \in Workers |-> {}]
    /\ succeededCount = 0
    /\ deskOwner = InitDesk
    /\ ownerVer = 0
    /\ offerState = "none"
    /\ offerRecipient = "none"
    /\ offerTime = 0
    /\ clock = 0
    /\ acceptedExpired = FALSE

(* intake.py:194-239 & shared_work.py:67-96 — First idempotent intake commit
   binds (source, request_id) and creates the single task on InitWorker. *)
IntakeSubmit ==
    /\ ~submitted
    /\ submitted' = TRUE
    /\ taskState' = [taskState EXCEPT ![InitWorker] = "queued"]
    /\ UNCHANGED <<taskGen, releasedTo, adoptedFrom, attemptActive,
                   permitPhase, permitGen, permitEnteredGens, succeededCount,
                   deskOwner, ownerVer, offerState, offerRecipient, offerTime,
                   clock, acceptedExpired>>

(* intake.py:203-209 — Duplicate retry with identical (source, request_id)
   after a dropped network reply returns the existing receipt with no mutation. *)
IntakeIdempotentRetry ==
    /\ submitted
    /\ UNCHANGED vars

(* reassignment.py:10-40 — Virgin queued task (generation=0, no handoff) is
   atomically transitioned to state='moved' targeting successor wNew. *)
ReassignRelease(wOld, wNew) ==
    /\ wOld \in Workers /\ wNew \in Workers /\ wOld # wNew
    /\ taskState[wOld] = "queued"
    /\ taskGen[wOld] = 0
    /\ ownerVer = 0
    /\ offerState = "none"
    /\ taskState' = [taskState EXCEPT ![wOld] = "moved"]
    /\ releasedTo' = [releasedTo EXCEPT ![wOld] = wNew]
    /\ UNCHANGED <<submitted, taskGen, adoptedFrom, attemptActive, permitPhase,
                   permitGen, permitEnteredGens, succeededCount, deskOwner,
                   ownerVer, offerState, offerRecipient, offerTime, clock,
                   acceptedExpired>>

(* reassignment.py:66-100 & rebalance.py:130-150 — Successor adopts task.
   In BUGGY_MODE=FALSE: confirms wOld durably committed state='moved' to wNew.
   In BUGGY_MODE=TRUE:  adopts after network ambiguity without confirm-release! *)
ReassignAdopt(wOld, wNew) ==
    /\ wOld \in Workers /\ wNew \in Workers /\ wOld # wNew
    /\ submitted
    /\ taskState[wNew] = "absent"
    /\ IF BUGGY_MODE THEN
           taskState[wOld] \in {"queued", "running", "moved"}
       ELSE
           taskState[wOld] = "moved" /\ releasedTo[wOld] = wNew
    /\ taskState' = [taskState EXCEPT ![wNew] = "queued"]
    /\ adoptedFrom' = [adoptedFrom EXCEPT ![wNew] = wOld]
    /\ UNCHANGED <<submitted, taskGen, releasedTo, attemptActive, permitPhase,
                   permitGen, permitEnteredGens, succeededCount, deskOwner,
                   ownerVer, offerState, offerRecipient, offerTime, clock,
                   acceptedExpired>>

(* store.py:213-260 — Reserve queued task on w, incrementing generation. *)
ReserveAttempt(w) ==
    /\ w \in Workers
    /\ taskState[w] = "queued"
    /\ taskGen[w] < MAX_GEN
    /\ LET g == taskGen[w] + 1
       IN /\ taskGen' = [taskGen EXCEPT ![w] = g]
          /\ taskState' = [taskState EXCEPT ![w] = "running"]
          /\ attemptActive' = [attemptActive EXCEPT ![w] = g]
          /\ permitPhase' = [permitPhase EXCEPT ![w] = "none"]
          /\ permitGen' = [permitGen EXCEPT ![w] = 0]
    /\ UNCHANGED <<submitted, releasedTo, adoptedFrom, permitEnteredGens,
                   succeededCount, deskOwner, ownerVer, offerState,
                   offerRecipient, offerTime, clock, acceptedExpired>>

(* permit.py:105-134 — Prepare and consume one-use O_EXCL admission permit
   bound strictly to the current generation attemptActive[w]. *)
PermitPrepareAndClaim(w) ==
    /\ w \in Workers
    /\ taskState[w] = "running"
    /\ attemptActive[w] > 0
    /\ attemptActive[w] \notin permitEnteredGens[w]
    /\ permitPhase[w] = "none"
    /\ permitPhase' = [permitPhase EXCEPT ![w] = "claimed"]
    /\ permitGen' = [permitGen EXCEPT ![w] = attemptActive[w]]
    /\ UNCHANGED <<submitted, taskState, taskGen, releasedTo, adoptedFrom,
                   attemptActive, permitEnteredGens, succeededCount, deskOwner,
                   ownerVer, offerState, offerRecipient, offerTime, clock,
                   acceptedExpired>>

(* permit.py:157-177 — Enter confined execution; seals entered.json once. *)
PermitEnter(w) ==
    /\ w \in Workers
    /\ taskState[w] = "running"
    /\ permitPhase[w] = "claimed"
    /\ permitGen[w] = attemptActive[w]
    /\ permitGen[w] \notin permitEnteredGens[w]
    /\ permitPhase' = [permitPhase EXCEPT ![w] = "entered"]
    /\ permitEnteredGens' = [permitEnteredGens EXCEPT ![w] = @ \cup {permitGen[w]}]
    /\ UNCHANGED <<submitted, taskState, taskGen, releasedTo, adoptedFrom,
                   attemptActive, permitGen, succeededCount, deskOwner,
                   ownerVer, offerState, offerRecipient, offerTime, clock,
                   acceptedExpired>>

(* store.py:303-344 — Current entered attempt finishes cleanly and commits result. *)
FinishSucceeded(w) ==
    /\ w \in Workers
    /\ taskState[w] = "running"
    /\ permitPhase[w] = "entered"
    /\ permitGen[w] = taskGen[w]
    /\ taskState' = [taskState EXCEPT ![w] = "succeeded"]
    /\ attemptActive' = [attemptActive EXCEPT ![w] = 0]
    /\ permitPhase' = [permitPhase EXCEPT ![w] = "none"]
    /\ succeededCount' = IF succeededCount < 2 THEN succeededCount + 1 ELSE 2
    /\ UNCHANGED <<submitted, taskGen, releasedTo, adoptedFrom, permitGen,
                   permitEnteredGens, deskOwner, ownerVer, offerState,
                   offerRecipient, offerTime, clock, acceptedExpired>>

(* store.py:303-344 — Pre-launch preparation failure requeues cleanly;
   post-entry crash or uncertain effect moves task to 'held' (no blind retry). *)
WorkerCrashOrFail(w) ==
    /\ w \in Workers
    /\ taskState[w] = "running"
    /\ attemptActive[w] = taskGen[w]
    /\ IF permitPhase[w] = "none" THEN
           \* Failed before worker handoff/entry: safe to requeue for next gen.
           taskState' = [taskState EXCEPT ![w] = "queued"]
       ELSE
           \* Claimed/entered attempt crashed with uncertain side effects -> held.
           taskState' = [taskState EXCEPT ![w] = "held"]
    /\ attemptActive' = [attemptActive EXCEPT ![w] = 0]
    /\ permitPhase' = [permitPhase EXCEPT ![w] = "none"]
    /\ UNCHANGED <<submitted, taskGen, releasedTo, adoptedFrom, permitGen,
                   permitEnteredGens, succeededCount, deskOwner, ownerVer,
                   offerState, offerRecipient, offerTime, clock, acceptedExpired>>

(* intake.py:254-269 & store.py:346-352 — Current desk owner cancels task. *)
CancelTask(w) ==
    /\ w \in Workers
    /\ taskState[w] \in {"queued", "running"}
    /\ taskState' = [taskState EXCEPT ![w] = "cancelled"]
    /\ attemptActive' = [attemptActive EXCEPT ![w] = 0]
    /\ permitPhase' = [permitPhase EXCEPT ![w] = "none"]
    /\ UNCHANGED <<submitted, taskGen, releasedTo, adoptedFrom, permitGen,
                   permitEnteredGens, succeededCount, deskOwner, ownerVer,
                   offerState, offerRecipient, offerTime, clock, acceptedExpired>>

(* handover.py:118-163 — Current desk owner offers management to another peer. *)
HandoverOffer(w, toDesk) ==
    /\ w \in Workers
    /\ toDesk \in Desks /\ toDesk # deskOwner
    /\ taskState[w] \in {"queued", "running"}
    /\ ownerVer < 3
    /\ (offerState # "pending" \/ clock >= offerTime + LIFETIME)
    /\ offerState' = "pending"
    /\ offerRecipient' = toDesk
    /\ offerTime' = clock
    /\ ownerVer' = ownerVer + 1
    /\ UNCHANGED <<submitted, taskState, taskGen, releasedTo, adoptedFrom,
                   attemptActive, permitPhase, permitGen, permitEnteredGens,
                   succeededCount, deskOwner, clock, acceptedExpired>>

(* handover.py:141-165 — Sender revokes pending handover offer. *)
HandoverRevoke(w) ==
    /\ w \in Workers
    /\ offerState = "pending"
    /\ offerState' = "revoked"
    /\ ownerVer' = IF ownerVer < 4 THEN ownerVer + 1 ELSE 4
    /\ UNCHANGED <<submitted, taskState, taskGen, releasedTo, adoptedFrom,
                   attemptActive, permitPhase, permitGen, permitEnteredGens,
                   succeededCount, deskOwner, offerRecipient, offerTime,
                   clock, acceptedExpired>>

(* handover.py:141-165 — Designated recipient accepts pending offer.
   In BUGGY_MODE=FALSE: enforces offerTime <= clock < offerTime + LIFETIME.
   In BUGGY_MODE=TRUE:  omits the LIFETIME expiry check. *)
HandoverAccept(w) ==
    /\ w \in Workers
    /\ taskState[w] \in {"queued", "running"}
    /\ offerState = "pending"
    /\ offerRecipient \in Desks
    /\ (BUGGY_MODE \/ (offerTime <= clock /\ clock < offerTime + LIFETIME))
    /\ offerState' = "accepted"
    /\ deskOwner' = offerRecipient
    /\ ownerVer' = IF ownerVer < 4 THEN ownerVer + 1 ELSE 4
    /\ acceptedExpired' = (acceptedExpired \/ (clock >= offerTime + LIFETIME))
    /\ UNCHANGED <<submitted, taskState, taskGen, releasedTo, adoptedFrom,
                   attemptActive, permitPhase, permitGen, permitEnteredGens,
                   succeededCount, offerRecipient, offerTime, clock>>

(* Monotonic wall-clock tick. *)
TickClock ==
    /\ clock < MAX_TIME
    /\ clock' = clock + 1
    /\ UNCHANGED <<submitted, taskState, taskGen, releasedTo, adoptedFrom,
                   attemptActive, permitPhase, permitGen, permitEnteredGens,
                   succeededCount, deskOwner, ownerVer, offerState,
                   offerRecipient, offerTime, acceptedExpired>>

Next ==
    \/ IntakeSubmit
    \/ IntakeIdempotentRetry
    \/ \E w1, w2 \in Workers : ReassignRelease(w1, w2) \/ ReassignAdopt(w1, w2)
    \/ \E w \in Workers :
        \/ ReserveAttempt(w)
        \/ PermitPrepareAndClaim(w)
        \/ PermitEnter(w)
        \/ FinishSucceeded(w)
        \/ WorkerCrashOrFail(w)
        \/ CancelTask(w)
        \/ HandoverRevoke(w)
        \/ HandoverAccept(w)
        \/ \E d \in Desks : HandoverOffer(w, d)
    \/ TickClock

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Safety Invariants                                                       *)
(***************************************************************************)

(* 1. At most one worker may run or hold an entered execution permit for the
      task at any time, and at most one successful result may ever commit. *)
NoDualAuthorizedExecution ==
    /\ Cardinality({w \in Workers : taskState[w] = "running" \/ permitPhase[w] = "entered"}) <= 1
    /\ succeededCount <= 1

(* 2. No successor worker may adopt a task unless its predecessor durably
      committed state='moved' targeting that exact successor. *)
ReleasedBeforeReassigned ==
    \A w \in Workers :
        adoptedFrom[w] # "none" =>
            (taskState[adoptedFrom[w]] = "moved" /\ releasedTo[adoptedFrom[w]] = w)

(* 3. An expired handover offer (clock >= offerTime + LIFETIME) can never commit. *)
ExpiredHandoverCannotCommit ==
    ~acceptedExpired

=============================================================================
