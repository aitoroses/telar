---- MODULE HostNudge ----
EXTENDS FiniteSets

CONSTANTS
    Seats,
    Debts,
    Messages,
    CaseStates,
    Mode

VARIABLES
    debts,
    unread,
    caseState,
    told,
    lastObservedWork,
    lastObservedWoken,
    woken,
    everWoken,
    missedWake,
    repeatWake,
    missedRecurrence,
    wokeWithoutWork

vars == <<
    debts, unread, caseState, told,
    lastObservedWork, lastObservedWoken, woken, everWoken,
    missedWake, repeatWake, missedRecurrence, wokeWithoutWork
>>

Work(s) == [debts |-> debts[s], unread |-> unread[s]]

Observed(w) == [present |-> TRUE, debts |-> w.debts, unread |-> w.unread]

NoObserved == [present |-> FALSE, debts |-> {}, unread |-> {}]

HasWork(w) == w.debts # {} \/ w.unread # {}

WorkSpace == [debts : SUBSET Debts, unread : SUBSET Messages]

Digest(s) ==
    IF Mode = "with_case_state"
    THEN [present |-> TRUE, seat |-> s, debts |-> debts[s], unread |-> unread[s], caseState |-> caseState]
    ELSE [present |-> TRUE, seat |-> s, debts |-> debts[s], unread |-> unread[s]]

NoDigest(s) ==
    IF Mode = "with_case_state"
    THEN [present |-> FALSE, seat |-> s, debts |-> {}, unread |-> {}, caseState |-> "none"]
    ELSE [present |-> FALSE, seat |-> s, debts |-> {}, unread |-> {}]

DigestSpace(s) ==
    IF Mode = "with_case_state"
    THEN {[present |-> TRUE, seat |-> s, debts |-> w.debts, unread |-> w.unread, caseState |-> cs] :
             w \in WorkSpace, cs \in CaseStates} \cup {NoDigest(s)}
    ELSE {[present |-> TRUE, seat |-> s, debts |-> w.debts, unread |-> w.unread] :
             w \in WorkSpace} \cup {NoDigest(s)}

DiffersFromTold(s) ==
    IF Mode = "told_set"
    THEN Digest(s) \notin told[s]
    ELSE Digest(s) # told[s]

ShouldTell(s) == DiffersFromTold(s) /\ HasWork(Work(s))

NextTold(s) ==
    IF Mode = "told_set"
    THEN IF ShouldTell(s) THEN told[s] \cup {Digest(s)} ELSE told[s]
    ELSE Digest(s)

TypeOK ==
    /\ debts \in [Seats -> SUBSET Debts]
    /\ unread \in [Seats -> SUBSET Messages]
    /\ caseState \in CaseStates
    /\ \A s \in Seats :
           IF Mode = "told_set"
           THEN told[s] \subseteq DigestSpace(s)
           ELSE told[s] \in DigestSpace(s)
    /\ lastObservedWork \in [Seats -> ({NoObserved} \cup {Observed(w) : w \in WorkSpace})]
    /\ lastObservedWoken \in [Seats -> BOOLEAN]
    /\ woken \in [Seats -> BOOLEAN]
    /\ everWoken \in [Seats -> SUBSET WorkSpace]
    /\ missedWake \in [Seats -> BOOLEAN]
    /\ repeatWake \in [Seats -> BOOLEAN]
    /\ missedRecurrence \in [Seats -> BOOLEAN]
    /\ wokeWithoutWork \in [Seats -> BOOLEAN]

Init ==
    /\ debts = [s \in Seats |-> {}]
    /\ unread = [s \in Seats |-> {}]
    /\ caseState \in CaseStates
    /\ told = [s \in Seats |-> IF Mode = "told_set" THEN {} ELSE NoDigest(s)]
    /\ lastObservedWork = [s \in Seats |-> NoObserved]
    /\ lastObservedWoken = [s \in Seats |-> FALSE]
    /\ woken = [s \in Seats |-> FALSE]
    /\ everWoken = [s \in Seats |-> {}]
    /\ missedWake = [s \in Seats |-> FALSE]
    /\ repeatWake = [s \in Seats |-> FALSE]
    /\ missedRecurrence = [s \in Seats |-> FALSE]
    /\ wokeWithoutWork = [s \in Seats |-> FALSE]

WorkChange(s) ==
    \E w \in WorkSpace :
        /\ w # Work(s)
        /\ debts' = [debts EXCEPT ![s] = w.debts]
        /\ unread' = [unread EXCEPT ![s] = w.unread]
        /\ woken' = [woken EXCEPT ![s] = (Observed(w) = lastObservedWork[s] /\ lastObservedWoken[s])]
        /\ UNCHANGED <<
               caseState, told, lastObservedWork, lastObservedWoken, everWoken,
               missedWake, repeatWake, missedRecurrence, wokeWithoutWork
           >>

CaseStateChange ==
    \E cs \in CaseStates :
        /\ cs # caseState
        /\ caseState' = cs
        /\ UNCHANGED <<
               debts, unread, told, lastObservedWork, lastObservedWoken, woken, everWoken,
               missedWake, repeatWake, missedRecurrence, wokeWithoutWork
           >>

Pass(s) ==
    /\ told' = [told EXCEPT ![s] = NextTold(s)]
    /\ lastObservedWork' = [lastObservedWork EXCEPT ![s] = Observed(Work(s))]
    /\ lastObservedWoken' = [lastObservedWoken EXCEPT ![s] =
           IF ShouldTell(s) THEN TRUE
           ELSE IF Observed(Work(s)) = lastObservedWork[s] THEN lastObservedWoken[s]
           ELSE FALSE]
    /\ woken' = [woken EXCEPT ![s] =
           IF ShouldTell(s) THEN TRUE
           ELSE IF Observed(Work(s)) = lastObservedWork[s] THEN woken[s]
           ELSE FALSE]
    /\ everWoken' = [everWoken EXCEPT ![s] =
           IF ShouldTell(s) THEN everWoken[s] \cup {Work(s)} ELSE everWoken[s]]
    /\ missedWake' = [missedWake EXCEPT ![s] =
           missedWake[s] \/ (HasWork(Work(s)) /\ ~woken[s] /\ ~ShouldTell(s))]
    /\ repeatWake' = [repeatWake EXCEPT ![s] =
           repeatWake[s] \/ (woken[s] /\ ShouldTell(s))]
    /\ missedRecurrence' = [missedRecurrence EXCEPT ![s] =
           missedRecurrence[s] \/ (
               HasWork(Work(s))
               /\ ~woken[s]
               /\ Work(s) \in everWoken[s]
               /\ ~ShouldTell(s)
           )]
    /\ wokeWithoutWork' = [wokeWithoutWork EXCEPT ![s] =
           wokeWithoutWork[s] \/ (~HasWork(Work(s)) /\ ShouldTell(s))]
    /\ UNCHANGED <<debts, unread, caseState>>

Next ==
    \/ (\E s \in Seats : WorkChange(s))
    \/ CaseStateChange
    \/ (\E s \in Seats : Pass(s))

Spec == Init /\ [][Next]_vars /\ \A s \in Seats : WF_vars(Pass(s))

WokenWithinOnePass == \A s \in Seats : ~missedWake[s]

NoRepeat == \A s \in Seats : ~repeatWake[s]

RecurrenceWakes == \A s \in Seats : ~missedRecurrence[s]

NoWakeWithoutWork == \A s \in Seats : ~wokeWithoutWork[s]

EventuallyWoken ==
    \A s \in Seats :
        (HasWork(Work(s)) /\ ~woken[s]) ~> (woken[s] \/ ~HasWork(Work(s)))
====
