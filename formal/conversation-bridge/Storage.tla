---- MODULE Storage ----
EXTENDS Naturals
CONSTANT Bug
VARIABLES step, valid, sent, visits, mode
s == <<step, valid, sent, visits, mode>>
Init == /\ step=0 /\ valid=TRUE /\ sent=0 /\ visits=0
        /\ mode \in {"open","resume","live"}
Next == IF step=8 THEN UNCHANGED s ELSE
        /\ step'=step+1 /\ UNCHANGED mode
        /\ valid' \in (IF step \in {4,5,6} THEN {valid,FALSE} ELSE {valid})
        /\ sent'=IF step \in {5,6} /\ (valid' \/ Bug="stale") THEN sent+1 ELSE sent
        /\ visits'=visits+(IF Bug="starve" THEN 0 ELSE 1)
Index == IF Bug="direct" THEN 8192*16 ELSE 100000
A == IF step \in {3,4,5,6} THEN 524304 ELSE 0
B == IF step<7 THEN 524304 ELSE 0
Extra == CASE Bug="spill" /\ step=2 -> 1013000
           [] Bug="copy" /\ step=4 -> 450006
           [] Bug="move" /\ step=5 -> 524288
           [] OTHER -> 0
Total == Index+A+B+98304+131072+Extra
Credit == IF step=4 THEN 262144+(IF Bug="prefix" THEN 1 ELSE 0) ELSE 0
Safe == /\ Total<=1400000 /\ Index<=100000 /\ Credit<=262144
        /\ visits=step /\ (~valid => sent<2)
        /\ (step=8 /\ valid => sent=2)
NoDrain == ~(step=8 /\ valid /\ sent=2 /\ mode="live")
NoCut == ~(step=8 /\ ~valid /\ sent=1)
NoDiscard == ~(step=8 /\ ~valid /\ sent=0)
====
