---- MODULE Batch ----
EXTENDS Bridge
VARIABLES width, together, cut, rows, refs, sent, live, js, outcome
local == <<width,together,cut,rows,refs,sent,live,js,outcome>>
Initial == /\ Start /\ width \in {256,257,300} /\ together \in BOOLEAN
           /\ cut=0 /\ rows=0 /\ refs=0 /\ sent=0 /\ live=0 /\ js=0
           /\ outcome="open" /\ stage="plan" /\ age=0 /\ visits=0
           /\ delta=0 /\ tracked=TRUE /\ resident=TRUE /\ failed=FALSE
           /\ doneRow=FALSE /\ rem=0
PlanRows == /\ stage="plan"
            /\ LET both == together /\ cut=0 /\ (width*2<=512 \/ Bug="group")
                   n == IF both THEN 2 ELSE 1
               IN /\ rows'=n /\ refs'=n*width
                  /\ sent'=IF Bug="earlyCut" THEN sent+width ELSE sent
            /\ stage'="body"
            /\ js'=IF Bug="alias" THEN 1048414+3000 ELSE 1048414+8
            /\ delta'=0 /\ UNCHANGED <<live,cut,outcome,tracked,resident,failed>>
PullRows == /\ stage="body" /\ stage'="publish"
            /\ live'=1027390+(IF Bug="copy" THEN 1027390 ELSE 150000)
            /\ delta'=IF Bug="prefix" THEN 60+262084+26 ELSE 60+262084
            /\ js'=0 /\ UNCHANGED <<cut,rows,refs,sent,outcome,tracked,resident,failed>>
PublishRows == /\ stage="publish"
               /\ cut'=cut+rows /\ sent'=sent+refs /\ rows'=0 /\ refs'=0
               /\ stage'=IF cut+rows=2 THEN "ack" ELSE "plan"
               /\ delta'=0 /\ live'=0
               /\ UNCHANGED <<js,outcome,tracked,resident,failed>>
StopRows == /\ stage \in {"body","publish"} /\ stage'="close"
            /\ rows'=0 /\ refs'=0 /\ live'=0 /\ js'=0 /\ delta'=0
            /\ outcome'="abort"
            /\ UNCHANGED <<sent,cut,tracked,resident,failed>>
FocusAck == /\ stage="ack" /\ resident /\ tracked
            /\ stage'="close" /\ outcome'="success" /\ delta'=Cap-1
            /\ tracked'=(Bug # "forget")
            /\ UNCHANGED <<cut,rows,refs,sent,live,js,resident,failed>>
Retire == /\ stage="close"
          /\ IF delta>Cap-512 THEN
               /\ stage'="close" /\ delta'=IF Bug="budget" THEN delta+512 ELSE 0
               /\ UNCHANGED <<tracked,resident,failed>>
             ELSE
               /\ delta'=512 /\ failed'=TRUE
               /\ IF failed THEN
                    /\ stage'="end" /\ resident'=FALSE /\ tracked'=FALSE
                  ELSE
                    /\ stage'="close" /\ resident' \in {TRUE,FALSE}
                    /\ tracked'=(Bug # "lost")
          /\ UNCHANGED local
Visit == /\ age<14
         /\ (PlanRows \/ PullRows \/ PublishRows \/ StopRows \/ FocusAck \/ Retire)
         /\ age'=age+1 /\ visits'=visits+(IF Bug="starve" THEN 0 ELSE 1)
         /\ UNCHANGED <<width,together,rem,doneRow>>
AdvanceRows == /\ UNCHANGED <<vars,work>>
               /\ (Visit \/ (stage="end" /\ UNCHANGED <<bridge,local>>))
Correct == /\ refs<=512 /\ sent=cut*width /\ cut<=2 /\ delta<=Cap
           /\ live<=1400000 /\ js<=1048576 /\ visits=age
           /\ (stage # "end" => tracked)
           /\ (stage="end" => ~resident /\ ~tracked /\ (outcome="abort" \/ cut=2))
           /\ (age>=10 => stage="end")
NoSplit == ~(stage="end" /\ together /\ width=257 /\ sent=514)
NoPacked == ~(stage="end" /\ together /\ width=256 /\ sent=512 /\ age=7)
NoHeld == ~(stage="close" /\ failed /\ resident /\ outcome="success")
NoLostAck == ~(stage="close" /\ failed /\ ~resident /\ outcome="success")
====
