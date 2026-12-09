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
    phase,
    lastObservedWork,
    everWoken,
    turnInFlight,
    lastWokenWork,
    wakesSameWork,
    noticesSameWork,
    missedAction,
    repeatWake,
    missedRecurrence,
    wokeWithoutWork,
    stuckWithoutWork,
    toldWhileStuck

vars == <<
    debts, twoMover, nonWaiting, unread, caseState, thread, pendingWake, turnParity,
    told, toldTurn, phase,
    lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork, noticesSameWork,
    missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldWhileStuck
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

SupportsStuck == Mode \in {"turn_then_stuck", "with_case_state", "with_non_waiting", "skip_two_mover"}

WillWake(s) == HasWork(ActiveWork(s)) /\ DiffersFromTold(s)

WillMarkStuck(s) ==
    /\ SupportsStuck
    /\ HasWork(ActiveWork(s))
    /\ ~DiffersFromTold(s)
    /\ TurnEndedSinceTell(s)
    /\ phase[s] = "Woken"

NextTold(s) ==
    IF Mode = "told_set"
    THEN IF WillWake(s) THEN told[s] \cup {Digest(s)} ELSE told[s]
    ELSE Digest(s)

NextPhase(s) ==
    IF ~HasWork(ActiveWork(s)) THEN "Clear"
    ELSE IF WillWake(s) THEN "Woken"
    ELSE IF WillMarkStuck(s) THEN "Stuck"
    ELSE phase[s]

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
    /\ phase \in [Seats -> {"Clear", "Woken", "Stuck"}]
    /\ lastObservedWork \in [Seats -> ({NoObserved} \cup {Observed(w) : w \in WorkSpace})]
    /\ everWoken \in [Seats -> SUBSET WorkSpace]
    /\ turnInFlight \in [Seats -> BOOLEAN]
    /\ lastWokenWork \in [Seats -> ({NoObserved} \cup {Observed(w) : w \in WorkSpace})]
    /\ wakesSameWork \in [Seats -> 0..2]
    /\ noticesSameWork \in [Seats -> 0..2]
    /\ missedAction \in [Seats -> BOOLEAN]
    /\ repeatWake \in [Seats -> BOOLEAN]
    /\ missedRecurrence \in [Seats -> BOOLEAN]
    /\ wokeWithoutWork \in [Seats -> BOOLEAN]
    /\ stuckWithoutWork \in [Seats -> BOOLEAN]
    /\ toldWhileStuck \in [Seats -> BOOLEAN]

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
    /\ phase = [s \in Seats |-> "Clear"]
    /\ lastObservedWork = [s \in Seats |-> NoObserved]
    /\ everWoken = [s \in Seats |-> {}]
    /\ turnInFlight = [s \in Seats |-> FALSE]
    /\ lastWokenWork = [s \in Seats |-> NoObserved]
    /\ wakesSameWork = [s \in Seats |-> 0]
    /\ noticesSameWork = [s \in Seats |-> 0]
    /\ missedAction = [s \in Seats |-> FALSE]
    /\ repeatWake = [s \in Seats |-> FALSE]
    /\ missedRecurrence = [s \in Seats |-> FALSE]
    /\ wokeWithoutWork = [s \in Seats |-> FALSE]
    /\ stuckWithoutWork = [s \in Seats |-> FALSE]
    /\ toldWhileStuck = [s \in Seats |-> FALSE]

WorkChange(s) ==
    \E w \in AllDebtSpace :
        /\ (w.debts # debts[s] \/ w.twoMover # twoMover[s] \/ w.nonWaiting # nonWaiting[s] \/ w.unread # unread[s])
        /\ debts' = [debts EXCEPT ![s] = w.debts]
        /\ twoMover' = [twoMover EXCEPT ![s] = w.twoMover]
        /\ nonWaiting' = [nonWaiting EXCEPT ![s] = w.nonWaiting]
        /\ unread' = [unread EXCEPT ![s] = w.unread]
        /\ UNCHANGED <<
               caseState, thread, pendingWake, turnParity,
               told, toldTurn, phase,
               lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork, noticesSameWork,
               missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldWhileStuck
           >>

CaseStateChange ==
    \E cs \in CaseStates :
        /\ cs # caseState
        /\ caseState' = cs
        /\ UNCHANGED <<
               debts, twoMover, nonWaiting, unread, thread, pendingWake, turnParity,
               told, toldTurn, phase,
               lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork, noticesSameWork,
               missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldWhileStuck
           >>

Wake(s) ==
    /\ thread[s] = "idle"
    /\ pendingWake[s]
    /\ thread' = [thread EXCEPT ![s] = "busy"]
    /\ pendingWake' = [pendingWake EXCEPT ![s] = FALSE]
    /\ UNCHANGED <<
           debts, twoMover, nonWaiting, unread, caseState, turnParity,
           told, toldTurn, phase,
           lastObservedWork, everWoken, turnInFlight, lastWokenWork, wakesSameWork, noticesSameWork,
           missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldWhileStuck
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
               told, toldTurn, phase,
               lastObservedWork, everWoken, lastWokenWork, wakesSameWork, noticesSameWork,
               missedAction, repeatWake, missedRecurrence, wokeWithoutWork, stuckWithoutWork, toldWhileStuck
           >>

Pass(s) ==
    /\ thread[s] = "idle"
    /\ told' = [told EXCEPT ![s] = NextTold(s)]
    /\ toldTurn' = [toldTurn EXCEPT ![s] = IF WillWake(s) THEN turnParity[s] ELSE toldTurn[s]]
    /\ phase' = [phase EXCEPT ![s] = NextPhase(s)]
    /\ pendingWake' = [pendingWake EXCEPT ![s] = pendingWake[s] \/ WillWake(s)]
    /\ lastObservedWork' = [lastObservedWork EXCEPT ![s] = Observed(Work(s))]
    /\ everWoken' = [everWoken EXCEPT ![s] =
           IF WillWake(s) THEN everWoken[s] \cup {Work(s)} ELSE everWoken[s]]
    /\ turnInFlight' = [turnInFlight EXCEPT ![s] =
           IF WillWake(s) THEN TRUE ELSE turnInFlight[s]]
    /\ lastWokenWork' = [lastWokenWork EXCEPT ![s] =
           IF WillWake(s) THEN Observed(Work(s)) ELSE lastWokenWork[s]]
    /\ wakesSameWork' = [wakesSameWork EXCEPT ![s] =
           IF ~HasWork(Work(s)) THEN 0
           ELSE IF Observed(Work(s)) # lastObservedWork[s] THEN (IF WillWake(s) THEN 1 ELSE 0)
           ELSE IF WillWake(s) THEN (IF wakesSameWork[s] < 2 THEN wakesSameWork[s] + 1 ELSE 2)
           ELSE wakesSameWork[s]]
    /\ noticesSameWork' = [noticesSameWork EXCEPT ![s] =
           IF ~HasWork(Work(s)) THEN 0
           ELSE IF Observed(Work(s)) # lastObservedWork[s] THEN (IF WillMarkStuck(s) THEN 1 ELSE 0)
           ELSE IF WillMarkStuck(s) THEN (IF noticesSameWork[s] < 2 THEN noticesSameWork[s] + 1 ELSE 2)
           ELSE noticesSameWork[s]]
    /\ missedAction' = [missedAction EXCEPT ![s] =
           missedAction[s] \/ (
               HasWork(Work(s))
               /\ ~(pendingWake[s] \/ WillWake(s))
               /\ NextPhase(s) # "Stuck"
           )]
    /\ repeatWake' = [repeatWake EXCEPT ![s] =
           repeatWake[s] \/ (
               turnInFlight[s]
               /\ Observed(Work(s)) = lastObservedWork[s]
               /\ Observed(Work(s)) = lastWokenWork[s]
               /\ WillWake(s)
           )]
    /\ missedRecurrence' = [missedRecurrence EXCEPT ![s] =
           missedRecurrence[s] \/ (
               HasWork(Work(s))
               /\ Observed(Work(s)) # lastObservedWork[s]
               /\ Work(s) \in everWoken[s]
               /\ ~WillWake(s)
           )]
    /\ wokeWithoutWork' = [wokeWithoutWork EXCEPT ![s] =
           wokeWithoutWork[s] \/ (~HasWork(Work(s)) /\ WillWake(s))]
    /\ stuckWithoutWork' = [stuckWithoutWork EXCEPT ![s] =
           stuckWithoutWork[s] \/ (~HasWork(Work(s)) /\ NextPhase(s) = "Stuck")]
    /\ toldWhileStuck' = [toldWhileStuck EXCEPT ![s] =
           toldWhileStuck[s] \/ (
               phase[s] = "Stuck" /\ Observed(Work(s)) = lastObservedWork[s] /\ WillWake(s)
           )]
    /\ UNCHANGED <<debts, twoMover, nonWaiting, unread, caseState, thread, turnParity>>

Next ==
    \/ (\E s \in Seats : WorkChange(s))
    \/ CaseStateChange
    \/ (\E s \in Seats : Pass(s))
    \/ (\E s \in Seats : Wake(s))
    \/ (\E s \in Seats : TurnEnds(s))

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ \A s \in Seats : WF_vars(Pass(s)) /\ WF_vars(Wake(s))

ActedWithinOnePass == \A s \in Seats : ~missedAction[s]

NoRepeat == \A s \in Seats : ~repeatWake[s]

StuckBounded == \A s \in Seats : wakesSameWork[s] <= 1 /\ noticesSameWork[s] <= 1 /\ ~toldWhileStuck[s]

RecurrenceWakes == \A s \in Seats : ~missedRecurrence[s]

NoWakeWithoutWork == \A s \in Seats : ~wokeWithoutWork[s]

NoStuckWithoutWork == \A s \in Seats : ~stuckWithoutWork[s]

Liveness ==
    \A s \in Seats :
        (thread[s] = "idle" /\ HasWork(Work(s))) ~>
            (thread[s] = "busy" \/ ~HasWork(Work(s)) \/ phase[s] = "Stuck")

NeverStuck == \A s \in Seats : phase[s] # "Stuck"
====
