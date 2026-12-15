---- MODULE Delivery ----
CONSTANT Bug
VARIABLES auth, owner, phase, op, ack, ready, result, activity, fault
vars == <<auth, owner, phase, op, ack, ready, result, activity, fault>>
Init == /\ auth = "old" /\ owner = "old" /\ op = TRUE
        /\ phase = "queued" /\ ack = "none" /\ ready = FALSE
        /\ result = "none" /\ activity = FALSE /\ fault = FALSE
Current == auth = "old" /\ owner = "old"
Live == Current /\ (result = "none" \/ op)
Check == /\ phase = "queued" /\ Live
         /\ phase' = "checked"
         /\ UNCHANGED <<auth,owner,op,ack,ready,result,activity,fault>>
Blocked == /\ phase = "checked" /\ Live /\ phase' = "queued"
           /\ UNCHANGED <<auth,owner,op,ack,ready,result,activity,fault>>
Write == /\ phase = "checked"
         /\ (Live \/ (Bug = "split" /\ result = "waiting" /\ auth = "reset"))
         /\ phase' \in {"partial","done"}
         /\ fault' = (fault \/ ~Live)
         /\ UNCHANGED <<auth,owner,op,ack,ready,result,activity>>
Finish == /\ phase = "partial" /\ (Live \/ Bug = "partial") /\ phase' = "done"
          /\ fault' = (fault \/ ~Live)
          /\ UNCHANGED <<auth,owner,op,ack,ready,result,activity>>
Receive == /\ ack = "none" /\ ack' = IF phase = "done" THEN "late" ELSE "early"
           /\ UNCHANGED <<auth,owner,op,ready,result,phase,activity,fault>>
Reject == /\ ack = "early" /\ ack' = "none"
          /\ UNCHANGED <<auth,owner,op,ready,result,phase,activity,fault>>
Accept == /\ phase = "done" /\ result \in {"none","waiting"}
          /\ (ack = "late" \/ (Bug = "early" /\ ack = "early"))
          /\ (Live \/ (Bug = "unchecked" /\ result = "waiting"))
          /\ fault' = (fault \/ ~Live \/ ack # "late")
          /\ ready' = TRUE /\ phase' = "idle" /\ ack' = "none"
          /\ result' = IF result = "waiting" THEN "committed" ELSE "registered"
          /\ UNCHANGED <<auth,owner,op,activity>>
Focus == /\ ready /\ Current /\ result = "registered" /\ op
         /\ phase' = "queued" /\ result' = "waiting" /\ ack' = "none"
         /\ UNCHANGED <<auth,owner,op,ready,activity,fault>>
LoseOperator == /\ op /\ op' = FALSE
                /\ UNCHANGED <<auth,owner,phase,ready,result,ack,activity,fault>>
Abort == /\ result = "waiting" /\ ~Live /\ result' = "aborted"
         /\ phase' = IF phase = "partial" THEN "closed" ELSE "idle"
         /\ ready' = (Current /\ phase # "partial")
         /\ UNCHANGED <<auth,owner,op,ack,activity,fault>>
Withdraw == /\ auth = "old" /\ auth' \in {"withdrawn","reset"}
            /\ ready' = FALSE /\ UNCHANGED <<owner,phase,op,ack,result,activity,fault>>
Disconnect == /\ owner = "old" /\ owner' = "gone" /\ ready' = FALSE
              /\ UNCHANGED <<auth,phase,op,ack,result,activity,fault>>
Replace == /\ owner # "new" /\ ~Current /\ owner' = "new" /\ ready' = FALSE
           /\ UNCHANGED <<auth,phase,op,ack,result,activity,fault>>
ReapOld == /\ owner = "new" /\ fault' = (fault \/ Bug = "detach")
           /\ UNCHANGED <<auth,owner,phase,op,ack,ready,result,activity>>
Activity == /\ activity' = ~activity /\ UNCHANGED <<auth,owner,phase,op,ack,ready,result,fault>>
Next == Check \/ Blocked \/ Write \/ Finish \/ Receive \/ Reject \/ Accept
        \/ Focus \/ LoseOperator \/ Abort \/ Withdraw \/ Disconnect \/ Replace \/ ReapOld \/ Activity
Safe == ~fault /\ (ready => Current)
NoFirstThenReset == ~(phase = "partial" /\ result = "waiting" /\ auth = "reset")
NoCommit == result # "committed"
NoAbort == result # "aborted"
NoDelayedReplacement == ~(owner = "new" /\ ack = "late" /\ result = "waiting")
====
