--------------------------- MODULE DeliveryAndSilence ---------------------------
(***************************************************************************)
(* Formal model of Cook's inbound event delivery, tool side-effect         *)
(* execution, visible reply vs SILENCE/NO_REPLY suppression, 256-entry     *)
(* receipt cache eviction, 7-day durable consumed-event ledger, process    *)
(* crashes, and duplicate transport (Slack/comms) redeliveries.            *)
(*                                                                         *)
(* Grounded in:                                                            *)
(*   - src/kernel/worker.rs:740-900   (admission, lookup_prepared, claim)  *)
(*   - src/kernel/worker.rs:1306-1330 (retire_owned_event)                 *)
(*   - src/kernel/worker.rs:1505-1536 (claim_execution_durable)            *)
(*   - src/kernel/worker.rs:1602-2222 (receipt cache, consumed.jsonl)      *)
(*   - src/kernel/worker.rs:3402-3495 (deliver_with_disposition / SILENCE) *)
(*                                                                         *)
(* Constant REAL_CURRENT_CODE_WINDOW:                                      *)
(*   - FALSE: fixed protocol — silent turns durably record consumption in  *)
(*            consumed.jsonl before clearing .inflight.                    *)
(*   - TRUE:  current Rust code at src/kernel/worker.rs:3413-3432 —        *)
(*            silent turns skip save_prepared and append_consumed_ledger   *)
(*            yet return DeliveryOutcome::Done { receipt_persisted: true } *)
(*            so retire_owned_event deletes .inflight with no ledger entry.*)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Events,                    \* Finite set of logical event scopes (e.g., {"e1", "e2"})
    CACHE_CAP,                 \* Scaled MAX_PUBLISHED_RECEIPTS (e.g., 1)
    REAL_CURRENT_CODE_WINDOW   \* TRUE models current src/kernel/worker.rs:3413-3432

VARIABLES
    inbox,                     \* SUBSET Events: currently spooled in state/inbox/
    replyKind,                 \* [Events -> {"normal", "silent"}]: model output class
    inflight,                  \* SUBSET Events: state/prepared/<scope>.inflight on disk
    uncertain,                 \* SUBSET Events: state/prepared/<scope>.uncertain.json on disk
    receiptCache,              \* [Events -> {"none", "pending", "published"}]: <scope>.json
    consumedLedger,            \* SUBSET Events: state/prepared/consumed.jsonl (7-day durable)
    outbox,                    \* SUBSET Events: state/outbox/<plugin>/ (idempotent)
    sideEffects,               \* [Events -> 0..2]: count of irreversible tool executions
    workerPhase,               \* [Events -> Phase]: volatile in-RAM worker state
    completedNormal,           \* SUBSET Events: retired normal turns
    completedSilent,           \* SUBSET Events: retired silent turns
    cacheEvicted               \* SUBSET Events: events that underwent cache eviction

vars == <<inbox, replyKind, inflight, uncertain, receiptCache, consumedLedger,
          outbox, sideEffects, workerPhase, completedNormal, completedSilent,
          cacheEvicted>>

Phases == {"idle", "claimed", "ran_effects", "prepared_pending",
           "published_unretired", "silent_done"}

PublishedCacheCount ==
    Cardinality({e \in Events : receiptCache[e] = "published"})

TypeOK ==
    /\ inbox \subseteq Events
    /\ replyKind \in [Events -> {"normal", "silent"}]
    /\ inflight \subseteq Events
    /\ uncertain \subseteq Events
    /\ receiptCache \in [Events -> {"none", "pending", "published"}]
    /\ consumedLedger \subseteq Events
    /\ outbox \subseteq Events
    /\ sideEffects \in [Events -> 0..2]
    /\ workerPhase \in [Events -> Phases]
    /\ completedNormal \subseteq Events
    /\ completedSilent \subseteq Events
    /\ cacheEvicted \subseteq Events

Init ==
    /\ inbox = {}
    /\ replyKind \in [Events -> {"normal", "silent"}]
    /\ inflight = {}
    /\ uncertain = {}
    /\ receiptCache = [e \in Events |-> "none"]
    /\ consumedLedger = {}
    /\ outbox = {}
    /\ sideEffects = [e \in Events |-> 0]
    /\ workerPhase = [e \in Events |-> "idle"]
    /\ completedNormal = {}
    /\ completedSilent = {}
    /\ cacheEvicted = {}

(* Transport delivers or redelivers logical event e into state/inbox/. *)
TransportDeliver(e) ==
    /\ e \notin inbox
    /\ inbox' = inbox \cup {e}
    /\ UNCHANGED <<replyKind, inflight, uncertain, receiptCache, consumedLedger,
                   outbox, sideEffects, workerPhase, completedNormal,
                   completedSilent, cacheEvicted>>

(* worker.rs:724-734 — Event scope already quarantined as uncertain: drop duplicate. *)
RejectUncertainDuplicate(e) ==
    /\ e \in inbox
    /\ workerPhase[e] = "idle"
    /\ e \in uncertain
    /\ inbox' = inbox \ {e}
    /\ UNCHANGED <<replyKind, inflight, uncertain, receiptCache, consumedLedger,
                   outbox, sideEffects, workerPhase, completedNormal,
                   completedSilent, cacheEvicted>>

(* worker.rs:748-757 — Duplicate redelivery hits published receipt cache or consumed.jsonl. *)
DedupAlreadyConsumed(e) ==
    /\ e \in inbox
    /\ workerPhase[e] = "idle"
    /\ e \notin uncertain
    /\ (receiptCache[e] = "published" \/ e \in consumedLedger)
    /\ inbox' = inbox \ {e}
    /\ inflight' = inflight \ {e}
    /\ UNCHANGED <<replyKind, uncertain, receiptCache, consumedLedger, outbox,
                   sideEffects, workerPhase, completedNormal, completedSilent,
                   cacheEvicted>>

(* worker.rs:795-805 — Crash left .inflight without prepared receipt or ledger entry:
   claim_execution_durable returns UncertainPriorAttempt -> quarantine_uncertain_event. *)
QuarantinePriorInflight(e) ==
    /\ e \in inbox
    /\ workerPhase[e] = "idle"
    /\ e \notin uncertain
    /\ receiptCache[e] = "none"
    /\ e \notin consumedLedger
    /\ e \in inflight
    /\ uncertain' = uncertain \cup {e}
    /\ inbox' = inbox \ {e}
    /\ inflight' = inflight \ {e}
    /\ UNCHANGED <<replyKind, receiptCache, consumedLedger, outbox, sideEffects,
                   workerPhase, completedNormal, completedSilent, cacheEvicted>>

(* worker.rs:795-850 — Fresh event admission: write durable .inflight claim. *)
ClaimForExecution(e) ==
    /\ e \in inbox
    /\ workerPhase[e] = "idle"
    /\ e \notin uncertain
    /\ receiptCache[e] = "none"
    /\ e \notin consumedLedger
    /\ e \notin inflight
    /\ inflight' = inflight \cup {e}
    /\ workerPhase' = [workerPhase EXCEPT ![e] = "claimed"]
    /\ UNCHANGED <<inbox, replyKind, uncertain, receiptCache, consumedLedger,
                   outbox, sideEffects, completedNormal, completedSilent,
                   cacheEvicted>>

(* process_one: engine runs tool side effects (e.g., bash/API/DB mutation). *)
ExecuteSideEffects(e) ==
    /\ workerPhase[e] = "claimed"
    /\ sideEffects' = [sideEffects EXCEPT ![e] = IF @ < 2 THEN @ + 1 ELSE 2]
    /\ workerPhase' = [workerPhase EXCEPT ![e] = "ran_effects"]
    /\ UNCHANGED <<inbox, replyKind, inflight, uncertain, receiptCache,
                   consumedLedger, outbox, completedNormal, completedSilent,
                   cacheEvicted>>

(* worker.rs:3465-3482 — Normal reply: save pending PreparedDelivery before outbox push. *)
PrepareNormalReply(e) ==
    /\ workerPhase[e] = "ran_effects"
    /\ replyKind[e] = "normal"
    /\ receiptCache' = [receiptCache EXCEPT ![e] = "pending"]
    /\ workerPhase' = [workerPhase EXCEPT ![e] = "prepared_pending"]
    /\ UNCHANGED <<inbox, replyKind, inflight, uncertain, consumedLedger, outbox,
                   sideEffects, completedNormal, completedSilent, cacheEvicted>>

(* worker.rs:758-766 & 2156-2222 — Publish prepared reply to outbox (idempotent),
   mark receipt published, and durably append to consumed.jsonl (save_prepared:2092). *)
PublishPrepared(e) ==
    /\ ( \/ workerPhase[e] = "prepared_pending"
         \/ (e \in inbox /\ workerPhase[e] = "idle" /\ e \notin uncertain
             /\ receiptCache[e] = "pending") )
    /\ outbox' = outbox \cup {e}
    /\ receiptCache' = [receiptCache EXCEPT ![e] = "published"]
    /\ consumedLedger' = consumedLedger \cup {e}
    /\ workerPhase' = [workerPhase EXCEPT ![e] = "published_unretired"]
    /\ UNCHANGED <<inbox, replyKind, inflight, uncertain, sideEffects,
                   completedNormal, completedSilent, cacheEvicted>>

(* worker.rs:1306-1311 — Retire normal event after durable receipt + ledger commit. *)
RetireNormal(e) ==
    /\ workerPhase[e] = "published_unretired"
    /\ inbox' = inbox \ {e}
    /\ inflight' = inflight \ {e}
    /\ workerPhase' = [workerPhase EXCEPT ![e] = "idle"]
    /\ completedNormal' = completedNormal \cup {e}
    /\ UNCHANGED <<replyKind, uncertain, receiptCache, consumedLedger, outbox,
                   sideEffects, completedSilent, cacheEvicted>>

(* worker.rs:2185-2197 & 1306-1320 (R8-02) — Outbox write succeeds, but saving
   published receipt/ledger fails (`receipt_persisted = false`): retire inbox
   while RETAINING .inflight claim so restart + redelivery never replays work. *)
PublishUnpersistedRetire(e) ==
    /\ workerPhase[e] = "prepared_pending"
    /\ outbox' = outbox \cup {e}
    /\ inbox' = inbox \ {e}
    /\ workerPhase' = [workerPhase EXCEPT ![e] = "idle"]
    /\ completedNormal' = completedNormal \cup {e}
    /\ UNCHANGED <<replyKind, inflight, uncertain, receiptCache, consumedLedger,
                   sideEffects, completedSilent, cacheEvicted>>

(* worker.rs:3413-3432 — Silent/suppressed turn (SILENCE / NO_REPLY / NO_UPDATE).
   In REAL_CURRENT_CODE_WINDOW=TRUE, skips consumed.jsonl and receiptCache yet
   returns DeliveryOutcome::Done { receipt_persisted: true }.
   In REAL_CURRENT_CODE_WINDOW=FALSE, durably appends to consumed.jsonl first. *)
CompleteSilentTurn(e) ==
    /\ workerPhase[e] = "ran_effects"
    /\ replyKind[e] = "silent"
    /\ IF REAL_CURRENT_CODE_WINDOW THEN
           /\ UNCHANGED <<consumedLedger, receiptCache>>
       ELSE
           /\ consumedLedger' = consumedLedger \cup {e}
           /\ receiptCache' = [receiptCache EXCEPT ![e] = "published"]
    /\ workerPhase' = [workerPhase EXCEPT ![e] = "silent_done"]
    /\ UNCHANGED <<inbox, replyKind, inflight, uncertain, outbox, sideEffects,
                   completedNormal, completedSilent, cacheEvicted>>

(* worker.rs:1306-1311 — Retire silent turn with receipt_persisted = true. *)
RetireSilent(e) ==
    /\ workerPhase[e] = "silent_done"
    /\ inbox' = inbox \ {e}
    /\ inflight' = inflight \ {e}
    /\ workerPhase' = [workerPhase EXCEPT ![e] = "idle"]
    /\ completedSilent' = completedSilent \cup {e}
    /\ UNCHANGED <<replyKind, uncertain, receiptCache, consumedLedger, outbox,
                   sideEffects, completedNormal, cacheEvicted>>

(* worker.rs:2146-2154 — Prune receipt cache above CACHE_CAP once durably in consumed.jsonl. *)
EvictReceiptCache(e) ==
    /\ receiptCache[e] = "published"
    /\ PublishedCacheCount > CACHE_CAP
    /\ e \in consumedLedger
    /\ receiptCache' = [receiptCache EXCEPT ![e] = "none"]
    /\ cacheEvicted' = cacheEvicted \cup {e}
    /\ UNCHANGED <<inbox, replyKind, inflight, uncertain, consumedLedger, outbox,
                   sideEffects, workerPhase, completedNormal, completedSilent>>

(* Process crash (SIGKILL / power loss): all volatile RAM workerPhase resets to idle;
   durable disk state (inbox, inflight, uncertain, receiptCache, consumedLedger, outbox) survives. *)
ProcessCrash ==
    /\ \E e \in Events : workerPhase[e] # "idle"
    /\ workerPhase' = [e \in Events |-> "idle"]
    /\ UNCHANGED <<inbox, replyKind, inflight, uncertain, receiptCache,
                   consumedLedger, outbox, sideEffects, completedNormal,
                   completedSilent, cacheEvicted>>

Next ==
    \/ \E e \in Events :
        \/ TransportDeliver(e)
        \/ RejectUncertainDuplicate(e)
        \/ DedupAlreadyConsumed(e)
        \/ QuarantinePriorInflight(e)
        \/ ClaimForExecution(e)
        \/ ExecuteSideEffects(e)
        \/ PrepareNormalReply(e)
        \/ PublishPrepared(e)
        \/ PublishUnpersistedRetire(e)
        \/ RetireNormal(e)
        \/ CompleteSilentTurn(e)
        \/ RetireSilent(e)
        \/ EvictReceiptCache(e)
    \/ ProcessCrash

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Safety Invariants                                                       *)
(***************************************************************************)

(* 1. No logical event may execute irreversible tool side effects more than once. *)
NoDuplicateSideEffect ==
    \A e \in Events : sideEffects[e] <= 1

(* 2. Every retired normal reply must be durably present in outbox, and no
      normal turn that executed side effects can vanish without either an
      outbox delivery, an in-flight/pending recovery artifact, or quarantine. *)
NoLostNormalReply ==
    \A e \in Events :
        /\ (e \in completedNormal => e \in outbox)
        /\ (replyKind[e] = "normal" /\ sideEffects[e] >= 1 /\ e \notin inbox
            /\ workerPhase[e] = "idle" /\ e \notin uncertain) => (e \in outbox)

(* 3. Every retired silent turn remains durably fenced even when absent from
      the volatile/256-entry receipt cache (after cache eviction or restart). *)
SilentTurnFencedAfterCacheEviction ==
    \A e \in Events :
        (e \in completedSilent /\ receiptCache[e] = "none")
            => (e \in consumedLedger \/ e \in inflight \/ e \in uncertain)

=============================================================================
