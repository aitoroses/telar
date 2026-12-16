---- MODULE Layout ----
EXTENDS Naturals
CONSTANT Bug
VARIABLES step, valid, sent, visits, mode, shape
s == <<step, valid, sent, visits, mode, shape>>
Init == /\ step=0 /\ valid=TRUE /\ sent=0 /\ visits=0
        /\ shape \in {500,420,8192,0}
        /\ mode \in {"open","resume","live"}
Next == IF step=8 THEN UNCHANGED s ELSE
        /\ step'=step+1 /\ UNCHANGED <<mode,shape>>
        /\ valid' \in (IF step \in {4,5,6} THEN {valid,FALSE} ELSE {valid})
        /\ sent'=IF step \in {5,6} /\ (valid' \/ Bug="stale") THEN sent+1 ELSE sent
        /\ visits'=visits+(IF Bug="starve" THEN 0 ELSE 1)
Pages == CASE shape=500 -> 11 [] shape=420 -> 13 [] shape=8192 -> 143 [] OTHER -> 3932
Index == IF Bug="direct" /\ shape=500 THEN 500*3000 ELSE 8192+Pages*4096+(((Pages+127) \div 128)+6)*1024
A == IF step \in {3,4,5,6} THEN 524304 ELSE 0
B == IF step<7 THEN 524304 ELSE 0
Extra == CASE Bug="spill" /\ step=2 -> 1013000
           [] Bug="copy" /\ step=4 -> 450006
           [] Bug="move" /\ step=5 -> 524288
           [] OTHER -> 0
Work == A+B+131072+131072+Extra
Total == Work+Index
Credit == IF step=4 THEN 262144+(IF Bug="prefix" THEN 1 ELSE 0) ELSE 0
Safe == /\ Work<=1400000 /\ Index<=16777216
        /\ (shape=500 => Index<=100000 /\ Total<=1400000) /\ Credit<=262144
        /\ visits=step /\ (~valid => sent<2)
        /\ (step=8 /\ valid => sent=2)
NoDrain == ~(step=8 /\ valid /\ sent=2 /\ mode="live")
NoCut == ~(step=8 /\ ~valid /\ sent=1)
NoDiscard == ~(step=8 /\ ~valid /\ sent=0)
====
