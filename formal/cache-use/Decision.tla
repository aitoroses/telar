---- MODULE Decision ----
EXTENDS Naturals, Sequences
CONSTANT Bug
VARIABLES flow, i, phase, env, base, rev, seen, left, lease, seats, used, bad, retried, published,
          mid, holder, strong, rows, blocked, calls, atProbe
physical == <<mid,holder,strong,rows,blocked,calls,atProbe>>
v == <<physical,flow,i,phase,env,base,rev,seen,left,lease,seats,used,bad,retried,published>>
E == <<"intent","create","pending","extend","ready">>
R == <<"clear1","clear2","resolve1","resolve2">>
S == <<"clear1","clear2","extend","use","shared","associate","probe","release","clear","exclusive","handoff","finish">>
H == <<"clear1","clear2","resolve1","resolve2","extend","exclusive","handoff","finish">>
op == IF i<=Len(flow) THEN flow[i] ELSE "end"
Old == {"clear1","clear2","resolve1","resolve2"}
Paths == {"use","exclusive"}
Pub == {"shared","associate","handoff","ready"}
Changes == {"home","trail","pool","observer","routes","receipt","store","identity","exit"}
Init == /\ flow \in {E,R,S,H} /\ i=1 /\ phase="plan"
        /\ env="stable" /\ base=env /\ rev=0 /\ seen=0
        /\ left=IF flow=E THEN {} ELSE IF flow=S THEN {"clear1","clear2","keep"}
                    ELSE Old \cup {"keep"}
        /\ lease="none" /\ seats=FALSE /\ used=FALSE
        /\ bad=FALSE
        /\ retried=FALSE /\ published=FALSE
        /\ mid \in (IF flow=S THEN {"A","absent","B"} ELSE {"A"})
        /\ holder \in (IF flow=S THEN {"reader","child"} ELSE {"reader"})
        /\ strong=TRUE /\ rows=0 /\ blocked=FALSE /\ calls=0 /\ atProbe=0
Leaf == IF flow=S /\ op="extend" THEN mid ELSE "A"
Forget == (Bug="absentReader" /\ mid="absent" /\ holder="reader")
          \/ (Bug="absentChild" /\ mid="absent" /\ holder="child")
          \/ (Bug="swapChild" /\ mid="B" /\ holder="child")
          \/ (Bug="swapReader" /\ mid="B" /\ holder="reader")
Plan == /\ phase="plan" /\ seats'=TRUE /\ phase'="sample"
        /\ UNCHANGED <<physical,flow,i,env,base,rev,seen,left,lease,used,bad,retried,published>>
Allowed == IF used THEN {"ok"} ELSE
    {"ok","home","trail","pool","observer","routes","receipt","store","identity"}
    \cup (IF op \in Old THEN {"exit"} ELSE {})
    \cup (IF op="associate" THEN {"subject","guarded"} ELSE {})
    \cup (IF op \in {"ready","shared","handoff"} THEN {"omitted"} ELSE {})
    \cup (IF op="shared" THEN {"resample"} ELSE {})
Sample == /\ phase="sample" /\ phase'="check"
          /\ \E f \in Allowed :
               /\ used'=(used \/ f#"ok")
               /\ env'=IF f \in {"ok","store"} THEN base ELSE f
               /\ rev'=IF f="store" THEN rev+1 ELSE rev
          /\ UNCHANGED <<physical,flow,i,base,seen,left,lease,seats,bad,retried,published>>
Stale == env#base \/ rev#seen
Miss == (rev#seen /\ Bug="store")
        \/ (env="omitted" /\ Bug=op)
        \/ (env \in {"subject","guarded","resample"} /\ Bug=env)
        \/ (env \in Changes /\ Bug=env)
        \/ (Bug=op /\ op \in Old /\ env="trail")
Check == /\ phase="check" /\ phase'=IF Stale /\ ~Miss THEN "defer" ELSE "pinned"
         /\ UNCHANGED <<physical,flow,i,env,base,rev,seen,left,lease,seats,used,bad,retried,published>>
Retry == /\ phase="defer" /\ phase'="plan" /\ seats'=FALSE
         /\ i'=IF lease="reserved" THEN 4 ELSE IF lease="pending" THEN (IF flow=S THEN 11 ELSE 6) ELSE i
         /\ lease'=IF lease="callback" THEN "recover" ELSE IF lease="live" THEN lease ELSE "none"
         /\ rev'=IF lease \in {"reserved","pending"} THEN rev+1 ELSE rev
         /\ seen'=rev' /\ env'=(IF op="associate" THEN "assocSync" ELSE "sync") /\ base'=env' /\ retried'=TRUE
         /\ UNCHANGED <<flow,left,used,bad,published,mid,holder,strong,blocked,calls,atProbe>>
         /\ rows'=IF lease="reserved" THEN 0 ELSE rows
clears == (op="probe" /\ strong) \/ (op="clear" /\ rows>0)
Bump == IF clears \/ op \in Old \cup Paths \cup {"associate","extend","finish"} THEN 1 ELSE 0
Commit == /\ phase="pinned" /\ bad'=(bad \/ Stale)
          /\ left'=IF op \in Old THEN left \ {op} ELSE left
          /\ rev'=rev+Bump /\ seen'=rev'
          /\ published'=(published \/ op \in Pub)
          /\ lease'=CASE clears -> "none" [] op="use" -> "reserved" [] op="exclusive" -> "pending"
                       [] op="handoff" -> "callback" [] op="associate" -> "live"
                       [] op="finish" -> "none" [] OTHER -> lease
          /\ seats'=(op#"shared" /\ op#"associate") /\ i'=i+1
          /\ phase'=IF i=Len(flow) THEN "end" ELSE IF op="associate" THEN "plan" ELSE "sample"
          /\ UNCHANGED <<flow,env,base,used,retried,mid,holder>>
          /\ strong'=(strong /\ (Leaf="A" \/ Forget))
          /\ rows'=IF op="use" THEN 2 ELSE IF clears THEN 0 ELSE rows
          /\ atProbe'=IF op="probe" THEN rev ELSE atProbe
          /\ calls'=IF op="handoff" THEN calls+1 ELSE calls
          /\ blocked'=(blocked \/ (op="probe" /\ ~strong))
Race == /\ phase="pinned" /\ ~used /\ Bug="window"
        /\ env'="routes" /\ used'=TRUE
        /\ UNCHANGED <<physical,flow,i,phase,base,rev,seen,left,lease,seats,bad,retried,published>>
Restart == /\ phase="sample" /\ flow=E /\ ~used /\ i>1
           /\ phase'="plan" /\ seats'=FALSE /\ used'=TRUE /\ retried'=TRUE
           /\ env'="reopened" /\ base'="reopened"
           /\ UNCHANGED <<physical,flow,i,rev,seen,left,lease,bad,published>>
Next == Race \/ Restart \/ Plan \/ Sample \/ Check \/ Retry \/ Commit \/ (phase="end" /\ UNCHANGED v)
Safe == /\ ~bad /\ (flow=E \/ "keep" \in left)
        /\ (phase="end" => (flow=E \/ left={"keep"}) /\ (flow=R \/ published))
        /\ (flow=S /\ i=8 /\ mid#"A" => rows=2 /\ blocked /\ lease="live" /\ calls=0)
        /\ (flow=S /\ i=8 /\ mid#"A" /\ phase="sample" /\ env=base /\ ~retried => rev=atProbe)
        /\ (flow=S /\ i=8 /\ mid="A" => rows=0 /\ ~blocked)
        /\ (lease="reserved" => rows=2)
        /\ (lease="recover" => op="finish")
        /\ (flow=S /\ phase="end" => rows=0)
        /\ (phase="end" /\ flow \in {H,S} => calls=1 /\ lease="none")
        /\ (calls>0 => rows=0)
        /\ (phase="end" /\ used => retried)
        /\ (phase="plan" => lease \notin {"reserved","pending"})
        /\ (phase="pinned" => seats \/ lease="reserved")
NoAssocRetry == ~(flow=S /\ phase="end" /\ retried /\ env="assocSync" /\ calls=1)
NoStable == ~(phase="end" /\ ~used /\ flow=H)
NoRetry == ~(phase="end" /\ retried /\ flow=S /\ blocked)
NoRecovery == ~(phase="end" /\ env="reopened" /\ flow=E /\ published)
NoDisjoint == ~(flow=S /\ i=8 /\ mid="A" /\ rows=0)
====
