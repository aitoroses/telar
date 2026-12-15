---- MODULE Batch_TTrace_1797378366 ----
EXTENDS Sequences, TLCExt, Batch, Toolbox, Naturals, TLC

_expression ==
    LET Batch_TEExpression == INSTANCE Batch_TEExpression
    IN Batch_TEExpression!expression
----

_trace ==
    LET Batch_TETrace == INSTANCE Batch_TETrace
    IN Batch_TETrace!trace
----

_inv ==
    ~(
        TLCGet("level") = Len(_TETrace)
        /\
        cut = (2)
        /\
        activity = (FALSE)
        /\
        auth = ("old")
        /\
        ack = ("none")
        /\
        delta = (512)
        /\
        js = (0)
        /\
        tracked = (FALSE)
        /\
        mixed = (FALSE)
        /\
        source = (0)
        /\
        used = (0)
        /\
        turn = (0)
        /\
        result = ("none")
        /\
        visits = (10)
        /\
        ready = (FALSE)
        /\
        checked = (0)
        /\
        rem = (0)
        /\
        passed = (FALSE)
        /\
        outcome = ("success")
        /\
        together = (TRUE)
        /\
        live = (0)
        /\
        resident = (FALSE)
        /\
        phase = ("queued")
        /\
        owner = ("old")
        /\
        op = (TRUE)
        /\
        fault = (FALSE)
        /\
        failed = (TRUE)
        /\
        rows = (0)
        /\
        sent = (514)
        /\
        doneRow = (FALSE)
        /\
        pc = ("seed")
        /\
        sibling = (0)
        /\
        stage = ("end")
        /\
        refs = (0)
        /\
        left = (0)
        /\
        width = (257)
        /\
        partial = (0)
        /\
        age = (10)
    )
----

_init ==
    /\ phase = _TETrace[1].phase
    /\ tracked = _TETrace[1].tracked
    /\ ready = _TETrace[1].ready
    /\ partial = _TETrace[1].partial
    /\ cut = _TETrace[1].cut
    /\ auth = _TETrace[1].auth
    /\ outcome = _TETrace[1].outcome
    /\ refs = _TETrace[1].refs
    /\ op = _TETrace[1].op
    /\ stage = _TETrace[1].stage
    /\ pc = _TETrace[1].pc
    /\ fault = _TETrace[1].fault
    /\ sibling = _TETrace[1].sibling
    /\ width = _TETrace[1].width
    /\ checked = _TETrace[1].checked
    /\ activity = _TETrace[1].activity
    /\ visits = _TETrace[1].visits
    /\ rem = _TETrace[1].rem
    /\ mixed = _TETrace[1].mixed
    /\ passed = _TETrace[1].passed
    /\ left = _TETrace[1].left
    /\ source = _TETrace[1].source
    /\ used = _TETrace[1].used
    /\ ack = _TETrace[1].ack
    /\ sent = _TETrace[1].sent
    /\ failed = _TETrace[1].failed
    /\ rows = _TETrace[1].rows
    /\ result = _TETrace[1].result
    /\ doneRow = _TETrace[1].doneRow
    /\ together = _TETrace[1].together
    /\ live = _TETrace[1].live
    /\ js = _TETrace[1].js
    /\ resident = _TETrace[1].resident
    /\ delta = _TETrace[1].delta
    /\ turn = _TETrace[1].turn
    /\ age = _TETrace[1].age
    /\ owner = _TETrace[1].owner
----

_next ==
    /\ \E i,j \in DOMAIN _TETrace:
        /\ \/ /\ j = i + 1
              /\ i = TLCGet("level")
        /\ phase  = _TETrace[i].phase
        /\ phase' = _TETrace[j].phase
        /\ tracked  = _TETrace[i].tracked
        /\ tracked' = _TETrace[j].tracked
        /\ ready  = _TETrace[i].ready
        /\ ready' = _TETrace[j].ready
        /\ partial  = _TETrace[i].partial
        /\ partial' = _TETrace[j].partial
        /\ cut  = _TETrace[i].cut
        /\ cut' = _TETrace[j].cut
        /\ auth  = _TETrace[i].auth
        /\ auth' = _TETrace[j].auth
        /\ outcome  = _TETrace[i].outcome
        /\ outcome' = _TETrace[j].outcome
        /\ refs  = _TETrace[i].refs
        /\ refs' = _TETrace[j].refs
        /\ op  = _TETrace[i].op
        /\ op' = _TETrace[j].op
        /\ stage  = _TETrace[i].stage
        /\ stage' = _TETrace[j].stage
        /\ pc  = _TETrace[i].pc
        /\ pc' = _TETrace[j].pc
        /\ fault  = _TETrace[i].fault
        /\ fault' = _TETrace[j].fault
        /\ sibling  = _TETrace[i].sibling
        /\ sibling' = _TETrace[j].sibling
        /\ width  = _TETrace[i].width
        /\ width' = _TETrace[j].width
        /\ checked  = _TETrace[i].checked
        /\ checked' = _TETrace[j].checked
        /\ activity  = _TETrace[i].activity
        /\ activity' = _TETrace[j].activity
        /\ visits  = _TETrace[i].visits
        /\ visits' = _TETrace[j].visits
        /\ rem  = _TETrace[i].rem
        /\ rem' = _TETrace[j].rem
        /\ mixed  = _TETrace[i].mixed
        /\ mixed' = _TETrace[j].mixed
        /\ passed  = _TETrace[i].passed
        /\ passed' = _TETrace[j].passed
        /\ left  = _TETrace[i].left
        /\ left' = _TETrace[j].left
        /\ source  = _TETrace[i].source
        /\ source' = _TETrace[j].source
        /\ used  = _TETrace[i].used
        /\ used' = _TETrace[j].used
        /\ ack  = _TETrace[i].ack
        /\ ack' = _TETrace[j].ack
        /\ sent  = _TETrace[i].sent
        /\ sent' = _TETrace[j].sent
        /\ failed  = _TETrace[i].failed
        /\ failed' = _TETrace[j].failed
        /\ rows  = _TETrace[i].rows
        /\ rows' = _TETrace[j].rows
        /\ result  = _TETrace[i].result
        /\ result' = _TETrace[j].result
        /\ doneRow  = _TETrace[i].doneRow
        /\ doneRow' = _TETrace[j].doneRow
        /\ together  = _TETrace[i].together
        /\ together' = _TETrace[j].together
        /\ live  = _TETrace[i].live
        /\ live' = _TETrace[j].live
        /\ js  = _TETrace[i].js
        /\ js' = _TETrace[j].js
        /\ resident  = _TETrace[i].resident
        /\ resident' = _TETrace[j].resident
        /\ delta  = _TETrace[i].delta
        /\ delta' = _TETrace[j].delta
        /\ turn  = _TETrace[i].turn
        /\ turn' = _TETrace[j].turn
        /\ age  = _TETrace[i].age
        /\ age' = _TETrace[j].age
        /\ owner  = _TETrace[i].owner
        /\ owner' = _TETrace[j].owner

\* Uncomment the ASSUME below to write the states of the error trace
\* to the given file in Json format. Note that you can pass any tuple
\* to `JsonSerialize`. For example, a sub-sequence of _TETrace.
    \* ASSUME
    \*     LET J == INSTANCE Json
    \*         IN J!JsonSerialize("Batch_TTrace_1797378366.json", _TETrace)

=============================================================================

 Note that you can extract this module `Batch_TEExpression`
  to a dedicated file to reuse `expression` (the module in the 
  dedicated `Batch_TEExpression.tla` file takes precedence 
  over the module `Batch_TEExpression` below).

---- MODULE Batch_TEExpression ----
EXTENDS Sequences, TLCExt, Batch, Toolbox, Naturals, TLC

expression == 
    [
        \* To hide variables of the `Batch` spec from the error trace,
        \* remove the variables below.  The trace will be written in the order
        \* of the fields of this record.
        phase |-> phase
        ,tracked |-> tracked
        ,ready |-> ready
        ,partial |-> partial
        ,cut |-> cut
        ,auth |-> auth
        ,outcome |-> outcome
        ,refs |-> refs
        ,op |-> op
        ,stage |-> stage
        ,pc |-> pc
        ,fault |-> fault
        ,sibling |-> sibling
        ,width |-> width
        ,checked |-> checked
        ,activity |-> activity
        ,visits |-> visits
        ,rem |-> rem
        ,mixed |-> mixed
        ,passed |-> passed
        ,left |-> left
        ,source |-> source
        ,used |-> used
        ,ack |-> ack
        ,sent |-> sent
        ,failed |-> failed
        ,rows |-> rows
        ,result |-> result
        ,doneRow |-> doneRow
        ,together |-> together
        ,live |-> live
        ,js |-> js
        ,resident |-> resident
        ,delta |-> delta
        ,turn |-> turn
        ,age |-> age
        ,owner |-> owner
        
        \* Put additional constant-, state-, and action-level expressions here:
        \* ,_stateNumber |-> _TEPosition
        \* ,_phaseUnchanged |-> phase = phase'
        
        \* Format the `phase` variable as Json value.
        \* ,_phaseJson |->
        \*     LET J == INSTANCE Json
        \*     IN J!ToJson(phase)
        
        \* Lastly, you may build expressions over arbitrary sets of states by
        \* leveraging the _TETrace operator.  For example, this is how to
        \* count the number of times a spec variable changed up to the current
        \* state in the trace.
        \* ,_phaseModCount |->
        \*     LET F[s \in DOMAIN _TETrace] ==
        \*         IF s = 1 THEN 0
        \*         ELSE IF _TETrace[s].phase # _TETrace[s-1].phase
        \*             THEN 1 + F[s-1] ELSE F[s-1]
        \*     IN F[_TEPosition - 1]
    ]

=============================================================================



Parsing and semantic processing can take forever if the trace below is long.
 In this case, it is advised to uncomment the module below to deserialize the
 trace from a generated binary file.

\*
\*---- MODULE Batch_TETrace ----
\*EXTENDS IOUtils, Batch, TLC
\*
\*trace == IODeserialize("Batch_TTrace_1797378366.bin", TRUE)
\*
\*=============================================================================
\*

---- MODULE Batch_TETrace ----
EXTENDS Batch, TLC

trace == 
    <<
    ([cut |-> 0,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 0,js |-> 0,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 0,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "open",together |-> TRUE,live |-> 0,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 0,sent |-> 0,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "plan",refs |-> 0,left |-> 0,width |-> 257,partial |-> 0,age |-> 0]),
    ([cut |-> 0,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 0,js |-> 1048422,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 1,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "open",together |-> TRUE,live |-> 0,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 1,sent |-> 0,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "body",refs |-> 257,left |-> 0,width |-> 257,partial |-> 0,age |-> 1]),
    ([cut |-> 0,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 262144,js |-> 0,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 2,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "open",together |-> TRUE,live |-> 1177390,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 1,sent |-> 0,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "publish",refs |-> 257,left |-> 0,width |-> 257,partial |-> 0,age |-> 2]),
    ([cut |-> 1,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 0,js |-> 0,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 3,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "open",together |-> TRUE,live |-> 0,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 0,sent |-> 257,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "plan",refs |-> 0,left |-> 0,width |-> 257,partial |-> 0,age |-> 3]),
    ([cut |-> 1,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 0,js |-> 1048422,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 4,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "open",together |-> TRUE,live |-> 0,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 1,sent |-> 257,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "body",refs |-> 257,left |-> 0,width |-> 257,partial |-> 0,age |-> 4]),
    ([cut |-> 1,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 262144,js |-> 0,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 5,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "open",together |-> TRUE,live |-> 1177390,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 1,sent |-> 257,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "publish",refs |-> 257,left |-> 0,width |-> 257,partial |-> 0,age |-> 5]),
    ([cut |-> 2,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 0,js |-> 0,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 6,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "open",together |-> TRUE,live |-> 0,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 0,sent |-> 514,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "ack",refs |-> 0,left |-> 0,width |-> 257,partial |-> 0,age |-> 6]),
    ([cut |-> 2,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 262143,js |-> 0,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 7,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "success",together |-> TRUE,live |-> 0,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 0,sent |-> 514,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "close",refs |-> 0,left |-> 0,width |-> 257,partial |-> 0,age |-> 7]),
    ([cut |-> 2,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 0,js |-> 0,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 8,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "success",together |-> TRUE,live |-> 0,resident |-> TRUE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> FALSE,rows |-> 0,sent |-> 514,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "close",refs |-> 0,left |-> 0,width |-> 257,partial |-> 0,age |-> 8]),
    ([cut |-> 2,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 512,js |-> 0,tracked |-> TRUE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 9,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "success",together |-> TRUE,live |-> 0,resident |-> FALSE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> TRUE,rows |-> 0,sent |-> 514,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "close",refs |-> 0,left |-> 0,width |-> 257,partial |-> 0,age |-> 9]),
    ([cut |-> 2,activity |-> FALSE,auth |-> "old",ack |-> "none",delta |-> 512,js |-> 0,tracked |-> FALSE,mixed |-> FALSE,source |-> 0,used |-> 0,turn |-> 0,result |-> "none",visits |-> 10,ready |-> FALSE,checked |-> 0,rem |-> 0,passed |-> FALSE,outcome |-> "success",together |-> TRUE,live |-> 0,resident |-> FALSE,phase |-> "queued",owner |-> "old",op |-> TRUE,fault |-> FALSE,failed |-> TRUE,rows |-> 0,sent |-> 514,doneRow |-> FALSE,pc |-> "seed",sibling |-> 0,stage |-> "end",refs |-> 0,left |-> 0,width |-> 257,partial |-> 0,age |-> 10])
    >>
----


=============================================================================

---- CONFIG Batch_TTrace_1797378366 ----
CONSTANTS
    Bug = "fixed"
    Case = "batch"

INVARIANT
    _inv

CHECK_DEADLOCK
    \* CHECK_DEADLOCK off because of PROPERTY or INVARIANT above.
    FALSE

INIT
    _init

NEXT
    _next

CONSTANT
    _TETrace <- _trace

ALIAS
    _expression
=============================================================================
\* Generated on Wed Dec 16 00:46:06 GMT+1 2026