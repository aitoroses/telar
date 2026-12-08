---- MODULE HostNudge ----
EXTENDS FiniteSets, Naturals

CONSTANTS
    Seats,
    Debts,
    TwoMoverDebts,
    NonWaitingDebts,
    Messages,
    CaseStates,
    Mode

VARIABLES
    debts,
    twoMover,
    nonWaiting,
    unread,
    caseState,
    thread,
    pendingWake,
    turnParity,
    told,
    toldTurn,
    attempts,
    reported,
    backoffDue,
    stuckInFlight,
    lastObservedWork,
    everWoken,
    turnInFlight,
    lastWokenWork,
    wakesSameWork,
    missedAction,
    repeatWake,
    missedRecurrence,
    wokeWithoutWork,
    stuckWithoutWork,
    toldBeforeBackoff

vars == <<
    debts, twoMover, nonWaiting, unread, caseState, thread, pendingWake, turnParity,
    told, toldTurn, attempts, reported, backoffDue, stuckInFlight,
    lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork,
    missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldBeforeBackoff
>>

Work(s) == [debts |-> debts[s] \cup twoMover[s], unread |-> unread[s]]

ActiveDebts(s) ==
    IF Mode = "with_non_waiting"
    THEN debts[s] \cup twoMover[s] \cup nonWaiting[s]
    ELSE IF Mode = "skip_two_mover"
    THEN debts[s]
    ELSE debts[s] \cup twoMover[s]

ActiveWork(s) == [debts |-> ActiveDebts(s), unread |-> unread[s]]

Observed(w) == [present |-> TRUE, debts |-> w.debts, unread |-> w.unread]

NoObserved == [present |-> FALSE, debts |-> {}, unread |-> {}]

HasWork(w) == w.debts # {} \/ w.unread # {}

WorkSpace == [debts : SUBSET (Debts \cup TwoMoverDebts), unread : SUBSET Messages]

AllDebtSpace ==
    [debts : SUBSET Debts, twoMover : SUBSET TwoMoverDebts, nonWaiting : SUBSET NonWaitingDebts, unread : SUBSET Messages]

ActiveWorkSpace ==
    IF Mode = "with_non_waiting"
    THEN [debts : SUBSET (Debts \cup TwoMoverDebts \cup NonWaitingDebts), unread : SUBSET Messages]
    ELSE IF Mode = "skip_two_mover"
    THEN [debts : SUBSET Debts, unread : SUBSET Messages]
    ELSE WorkSpace

Digest(s) ==
    IF Mode = "with_case_state"
    THEN [present |-> TRUE, seat |-> s, debts |-> ActiveDebts(s), unread |-> unread[s], caseState |-> caseState]
    ELSE [present |-> TRUE, seat |-> s, debts |-> ActiveDebts(s), unread |-> unread[s]]

NoDigest(s) ==
    IF Mode = "with_case_state"
    THEN [present |-> FALSE, seat |-> s, debts |-> {}, unread |-> {}, caseState |-> "none"]
    ELSE [present |-> FALSE, seat |-> s, debts |-> {}, unread |-> {}]

DigestSpace(s) ==
    IF Mode = "with_case_state"
    THEN {[present |-> TRUE, seat |-> s, debts |-> w.debts, unread |-> w.unread, caseState |-> cs] :
             w \in ActiveWorkSpace, cs \in CaseStates} \cup {NoDigest(s)}
    ELSE {[present |-> TRUE, seat |-> s, debts |-> w.debts, unread |-> w.unread] :
             w \in ActiveWorkSpace} \cup {NoDigest(s)}

DiffersFromTold(s) ==
    IF Mode = "told_set"
    THEN Digest(s) \notin told[s]
    ELSE Digest(s) # told[s]

TurnEndedSinceTell(s) == turnParity[s] # toldTurn[s]

SupportsRewake == Mode \in {"rewake_then_stuck", "with_case_state", "with_non_waiting", "skip_two_mover"}

WillInitialWake(s) == HasWork(ActiveWork(s)) /\ DiffersFromTold(s)

WillRewake(s) ==
    /\ SupportsRewake
    /\ HasWork(ActiveWork(s))
    /\ ~DiffersFromTold(s)
    /\ TurnEndedSinceTell(s)
    /\ attempts[s] = 1
    /\ ~reported[s]

WillStuckRewake(s) ==
    /\ SupportsRewake
    /\ HasWork(ActiveWork(s))
    /\ ~DiffersFromTold(s)
    /\ reported[s]
    /\ ~stuckInFlight[s]
    /\ backoffDue[s]

WillFinishStuckTurn(s) ==
    /\ SupportsRewake
    /\ HasWork(ActiveWork(s))
    /\ ~DiffersFromTold(s)
    /\ reported[s]
    /\ stuckInFlight[s]
    /\ TurnEndedSinceTell(s)

WillTell(s) == WillInitialWake(s) \/ WillRewake(s) \/ WillStuckRewake(s)

WillMarkStuck(s) ==
    /\ SupportsRewake
    /\ HasWork(ActiveWork(s))
    /\ ~DiffersFromTold(s)
    /\ TurnEndedSinceTell(s)
    /\ attempts[s] = 2
    /\ ~reported[s]

NextTold(s) ==
    IF Mode = "told_set"
    THEN IF WillTell(s) THEN told[s] \cup {Digest(s)} ELSE told[s]
    ELSE Digest(s)

NextAttempts(s) ==
    IF ~HasWork(ActiveWork(s)) THEN 0
    ELSE IF WillInitialWake(s) THEN 1
    ELSE IF WillRewake(s) THEN 2
    ELSE attempts[s]

NextReported(s) ==
    IF ~HasWork(ActiveWork(s)) \/ WillInitialWake(s) THEN FALSE
    ELSE IF WillMarkStuck(s) THEN TRUE
    ELSE reported[s]

NextStuckInFlight(s) ==
    IF ~HasWork(ActiveWork(s)) \/ WillInitialWake(s) THEN FALSE
    ELSE IF WillStuckRewake(s) THEN TRUE
    ELSE IF WillFinishStuckTurn(s) THEN FALSE
    ELSE stuckInFlight[s]

NextBackoffDue(s) ==
    IF ~HasWork(ActiveWork(s)) \/ WillInitialWake(s) \/ WillMarkStuck(s) \/ WillStuckRewake(s) \/ WillFinishStuckTurn(s)
    THEN FALSE
    ELSE backoffDue[s]

TypeOK ==
    /\ debts \in [Seats -> SUBSET Debts]
    /\ twoMover \in [Seats -> SUBSET TwoMoverDebts]
    /\ nonWaiting \in [Seats -> SUBSET NonWaitingDebts]
    /\ unread \in [Seats -> SUBSET Messages]
    /\ caseState \in CaseStates
    /\ thread \in [Seats -> {"idle", "busy"}]
    /\ pendingWake \in [Seats -> BOOLEAN]
    /\ turnParity \in [Seats -> {0, 1}]
    /\ \A s \in Seats :
           IF Mode = "told_set"
           THEN told[s] \subseteq DigestSpace(s)
           ELSE told[s] \in DigestSpace(s)
    /\ toldTurn \in [Seats -> {0, 1}]
    /\ attempts \in [Seats -> 0..2]
    /\ reported \in [Seats -> BOOLEAN]
    /\ backoffDue \in [Seats -> BOOLEAN]
    /\ stuckInFlight \in [Seats -> BOOLEAN]
    /\ lastObservedWork \in [Seats -> ({NoObserved} \cup {Observed(w) : w \in WorkSpace})]
    /\ everWoken \in [Seats -> SUBSET WorkSpace]
    /\ turnInFlight \in [Seats -> BOOLEAN]
    /\ lastWokenWork \in [Seats -> ({NoObserved} \cup {Observed(w) : w \in WorkSpace})]
    /\ wakesSameWork \in [Seats -> 0..3]
    /\ missedAction \in [Seats -> BOOLEAN]
    /\ repeatWake \in [Seats -> BOOLEAN]
    /\ missedRecurrence \in [Seats -> BOOLEAN]
    /\ wokeWithoutWork \in [Seats -> BOOLEAN]
    /\ stuckWithoutWork \in [Seats -> BOOLEAN]
    /\ toldBeforeBackoff \in [Seats -> BOOLEAN]

Init ==
    /\ debts = [s \in Seats |-> {}]
    /\ twoMover = [s \in Seats |-> {}]
    /\ nonWaiting = [s \in Seats |-> {}]
    /\ unread = [s \in Seats |-> {}]
    /\ caseState \in CaseStates
    /\ thread = [s \in Seats |-> "idle"]
    /\ pendingWake = [s \in Seats |-> FALSE]
    /\ turnParity = [s \in Seats |-> 0]
    /\ told = [s \in Seats |-> IF Mode = "told_set" THEN {} ELSE NoDigest(s)]
    /\ toldTurn = [s \in Seats |-> 0]
    /\ attempts = [s \in Seats |-> 0]
    /\ reported = [s \in Seats |-> FALSE]
    /\ backoffDue = [s \in Seats |-> FALSE]
    /\ stuckInFlight = [s \in Seats |-> FALSE]
    /\ lastObservedWork = [s \in Seats |-> NoObserved]
    /\ everWoken = [s \in Seats |-> {}]
    /\ turnInFlight = [s \in Seats |-> FALSE]
    /\ lastWokenWork = [s \in Seats |-> NoObserved]
    /\ wakesSameWork = [s \in Seats |-> 0]
    /\ missedAction = [s \in Seats |-> FALSE]
    /\ repeatWake = [s \in Seats |-> FALSE]
    /\ missedRecurrence = [s \in Seats |-> FALSE]
    /\ wokeWithoutWork = [s \in Seats |-> FALSE]
    /\ stuckWithoutWork = [s \in Seats |-> FALSE]
    /\ toldBeforeBackoff = [s \in Seats |-> FALSE]

WorkChange(s) ==
    \E w \in AllDebtSpace :
        /\ (w.debts # debts[s] \/ w.twoMover # twoMover[s] \/ w.nonWaiting # nonWaiting[s] \/ w.unread # unread[s])
        /\ debts' = [debts EXCEPT ![s] = w.debts]
        /\ twoMover' = [twoMover EXCEPT ![s] = w.twoMover]
        /\ nonWaiting' = [nonWaiting EXCEPT ![s] = w.nonWaiting]
        /\ unread' = [unread EXCEPT ![s] = w.unread]
        /\ UNCHANGED <<
               caseState, thread, pendingWake, turnParity,
               told, toldTurn, attempts, reported, backoffDue, stuckInFlight,
               lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork,
               missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldBeforeBackoff
           >>

CaseStateChange ==
    \E cs \in CaseStates :
        /\ cs # caseState
        /\ caseState' = cs
        /\ UNCHANGED <<
               debts, twoMover, nonWaiting, unread, thread, pendingWake, turnParity,
               told, toldTurn, attempts, reported, backoffDue, stuckInFlight,
               lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork,
               missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldBeforeBackoff
           >>

BackoffFires(s) ==
    /\ reported[s]
    /\ ~stuckInFlight[s]
    /\ ~backoffDue[s]
    /\ backoffDue' = [backoffDue EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<
           debts, twoMover, nonWaiting, unread, caseState, thread, pendingWake, turnParity,
           told, toldTurn, attempts, reported, stuckInFlight,
           lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork,
           missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldBeforeBackoff
       >>

Wake(s) ==
    /\ thread[s] = "idle"
    /\ pendingWake[s]
    /\ thread' = [thread EXCEPT ![s] = "busy"]
    /\ pendingWake' = [pendingWake EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<
           debts, twoMover, nonWaiting, unread, caseState, turnParity,
           told, toldTurn, attempts, reported, backoffDue, stuckInFlight,
           lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork,
           missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldBeforeBackoff
       >>

TurnEnds(s) ==
    /\ thread[s] = "busy"
    /\ \E w \in AllDebtSpace :
        /\ debts' = [debts EXCEPT ![s] = w.debts]
        /\ twoMover' = [twoMover EXCEPT ![s] = w.twoMover]
        /\ nonWaiting' = [nonWaiting EXCEPT ![s] = w.nonWaiting]
        /\ unread' = [unread EXCEPT ![s] = w.unread]
        /\ thread' = [thread EXCEPT ![s] = "idle"]
        /\ turnParity' = [turnParity EXCEPT ![s] = 1 - turnParity[s]]
        /\ turnInFlight' = [turnInFlight EXCEPT ![s] = FALSE]
        /\ UNCHANGED <<
               caseState, pendingWake,
               told, toldTurn, attempts, reported, backoffDue, stuckInFlight,
               lastObservedWork, everWoken, lastWokenWork, wakesSameWork,
               missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldBeforeBackoff
           >>

Pass(s) ==
    /\ thread[s] = "idle"
    /\ told' = [told EXCEPT ![s] = NextTold(s)]
    /\ toldTurn' = [toldTurn EXCEPT ![s] = IF WillTell(s) THEN turnParity[s] ELSE toldTurn[s]]
    /\ attempts' = [attempts EXCEPT ![s] = NextAttempts(s)]
    /\ reported' = [reported EXCEPT ![s] = NextReported(s)]
    /\ backoffDue' = [backoffDue EXCEPT ![s] = NextBackoffDue(s)]
    /\ stuckInFlight' = [stuckInFlight EXCEPT ![s] = NextStuckInFlight(s)]
    /\ pendingWake' = [pendingWake EXCEPT ![s] = pendingWake[s] \/ WillTell(s)]
    /\ lastObservedWork' = [lastObservedWork EXCEPT ![s] = Observed(Work(s))]
    /\ everWoken' = [everWoken EXCEPT ![s] =
           IF WillTell(s) THEN everWoken[s] \cup {Work(s)} ELSE everWoken[s]]
    /\ turnInFlight' = [turnInFlight EXCEPT ![s] =
           IF WillTell(s) THEN TRUE ELSE turnInFlight[s]]
    /\ lastWokenWork' = [lastWokenWork EXCEPT ![s] =
           IF WillTell(s) THEN Observed(Work(s)) ELSE lastWokenWork[s]]
    /\ wakesSameWork' = [wakesSameWork EXCEPT ![s] =
           IF ~HasWork(Work(s)) THEN 0
           ELSE IF Observed(Work(s)) # lastObservedWork[s] THEN (IF WillTell(s) THEN 1 ELSE 0)
           ELSE IF WillTell(s) /\ ~reported[s] THEN (IF wakesSameWork[s] < 3 THEN wakesSameWork[s] + 1 ELSE 3)
           ELSE wakesSameWork[s]]
    /\ missedAction' = [missedAction EXCEPT ![s] =
           missedAction[s] \/ (
               HasWork(Work(s))
               /\ ~(pendingWake[s] \/ WillTell(s))
               /\ ~NextReported(s)
           )]
    /\ repeatWake' = [repeatWake EXCEPT ![s] =
           repeatWake[s] \/ (
               turnInFlight[s]
               /\ Observed(Work(s)) = lastObservedWork[s]
               /\ Observed(Work(s)) = lastWokenWork[s]
               /\ WillTell(s)
           )]
    /\ missedRecurrence' = [missedRecurrence EXCEPT ![s] =
           missedRecurrence[s] \/ (
               HasWork(Work(s))
               /\ Observed(Work(s)) # lastObservedWork[s]
               /\ Work(s) \in everWoken[s]
               /\ ~WillTell(s)
           )]
    /\ wokeWithoutWork' = [wokeWithoutWork EXCEPT ![s] =
           wokeWithoutWork[s] \/ (~HasWork(Work(s)) /\ WillTell(s))]
    /\ stuckWithoutWork' = [stuckWithoutWork EXCEPT ![s] =
           stuckWithoutWork[s] \/ (~HasWork(Work(s)) /\ NextReported(s))]
    /\ toldBeforeBackoff' = [toldBeforeBackoff EXCEPT ![s] =
           toldBeforeBackoff[s] \/ (
               reported[s]
               /\ Observed(Work(s)) = lastObservedWork[s]
               /\ WillTell(s)
               /\ (~backoffDue[s] \/ stuckInFlight[s])
           )]
    /\ UNCHANGED <<debts, twoMover, nonWaiting, unread, caseState, thread, turnParity>>

Next ==
    \/ (\E s \in Seats : WorkChange(s))
    \/ CaseStateChange
    \/ (\E s \in Seats : BackoffFires(s))
    \/ (\E s \in Seats : Pass(s))
    \/ (\E s \in Seats : Wake(s))
    \/ (\E s \in Seats : TurnEnds(s))

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ \A s \in Seats : WF_vars(Pass(s)) /\ WF_vars(Wake(s)) /\ WF_vars(BackoffFires(s))

ActedWithinOnePass == \A s \in Seats : ~missedAction[s]

NoRepeat == \A s \in Seats : ~repeatWake[s]

StuckBackoffGated == \A s \in Seats : ~toldBeforeBackoff[s]

StuckBounded == \A s \in Seats : wakesSameWork[s] <= 2 /\ ~toldBeforeBackoff[s]

RecurrenceWakes == \A s \in Seats : ~missedRecurrence[s]

NoWakeWithoutWork == \A s \in Seats : ~wokeWithoutWork[s]

NoStuckWithoutWork == \A s \in Seats : ~stuckWithoutWork[s]

Liveness ==
    \A s \in Seats :
        (thread[s] = "idle" /\ HasWork(Work(s))) ~>
            (thread[s] = "busy" \/ ~HasWork(Work(s)) \/ reported[s])

StuckEventuallyRewakes ==
    \A s \in Seats :
        (thread[s] = "idle" /\ HasWork(Work(s)) /\ reported[s]) ~>
            (thread[s] = "busy" \/ ~HasWork(Work(s)) \/ ~reported[s])

NeverReported == \A s \in Seats : ~reported[s]
====
