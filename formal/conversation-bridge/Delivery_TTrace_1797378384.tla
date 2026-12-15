---- MODULE Delivery_TTrace_1797378384 ----
EXTENDS Sequences, TLCExt, Toolbox, Naturals, TLC, Delivery

_expression ==
    LET Delivery_TEExpression == INSTANCE Delivery_TEExpression
    IN Delivery_TEExpression!expression
----

_trace ==
    LET Delivery_TETrace == INSTANCE Delivery_TETrace
    IN Delivery_TETrace!trace
----

_inv ==
    ~(
        TLCGet("level") = Len(_TETrace)
        /\
        result = ("committed")
        /\
        owner = ("old")
        /\
        phase = ("idle")
        /\
        op = (FALSE)
        /\
        activity = (FALSE)
        /\
        auth = ("old")
        /\
        ready = (TRUE)
        /\
        ack = ("none")
        /\
        fault = (TRUE)
    )
----

_init ==
    /\ result = _TETrace[1].result
    /\ owner = _TETrace[1].owner
    /\ fault = _TETrace[1].fault
    /\ auth = _TETrace[1].auth
    /\ op = _TETrace[1].op
    /\ phase = _TETrace[1].phase
    /\ ack = _TETrace[1].ack
    /\ ready = _TETrace[1].ready
    /\ activity = _TETrace[1].activity
----

_next ==
    /\ \E i,j \in DOMAIN _TETrace:
        /\ \/ /\ j = i + 1
              /\ i = TLCGet("level")
        /\ result  = _TETrace[i].result
        /\ result' = _TETrace[j].result
        /\ owner  = _TETrace[i].owner
        /\ owner' = _TETrace[j].owner
        /\ fault  = _TETrace[i].fault
        /\ fault' = _TETrace[j].fault
        /\ auth  = _TETrace[i].auth
        /\ auth' = _TETrace[j].auth
        /\ op  = _TETrace[i].op
        /\ op' = _TETrace[j].op
        /\ phase  = _TETrace[i].phase
        /\ phase' = _TETrace[j].phase
        /\ ack  = _TETrace[i].ack
        /\ ack' = _TETrace[j].ack
        /\ ready  = _TETrace[i].ready
        /\ ready' = _TETrace[j].ready
        /\ activity  = _TETrace[i].activity
        /\ activity' = _TETrace[j].activity

\* Uncomment the ASSUME below to write the states of the error trace
\* to the given file in Json format. Note that you can pass any tuple
\* to `JsonSerialize`. For example, a sub-sequence of _TETrace.
    \* ASSUME
    \*     LET J == INSTANCE Json
    \*         IN J!JsonSerialize("Delivery_TTrace_1797378384.json", _TETrace)

=============================================================================

 Note that you can extract this module `Delivery_TEExpression`
  to a dedicated file to reuse `expression` (the module in the 
  dedicated `Delivery_TEExpression.tla` file takes precedence 
  over the module `Delivery_TEExpression` below).

---- MODULE Delivery_TEExpression ----
EXTENDS Sequences, TLCExt, Toolbox, Naturals, TLC, Delivery

expression == 
    [
        \* To hide variables of the `Delivery` spec from the error trace,
        \* remove the variables below.  The trace will be written in the order
        \* of the fields of this record.
        result |-> result
        ,owner |-> owner
        ,fault |-> fault
        ,auth |-> auth
        ,op |-> op
        ,phase |-> phase
        ,ack |-> ack
        ,ready |-> ready
        ,activity |-> activity
        
        \* Put additional constant-, state-, and action-level expressions here:
        \* ,_stateNumber |-> _TEPosition
        \* ,_resultUnchanged |-> result = result'
        
        \* Format the `result` variable as Json value.
        \* ,_resultJson |->
        \*     LET J == INSTANCE Json
        \*     IN J!ToJson(result)
        
        \* Lastly, you may build expressions over arbitrary sets of states by
        \* leveraging the _TETrace operator.  For example, this is how to
        \* count the number of times a spec variable changed up to the current
        \* state in the trace.
        \* ,_resultModCount |->
        \*     LET F[s \in DOMAIN _TETrace] ==
        \*         IF s = 1 THEN 0
        \*         ELSE IF _TETrace[s].result # _TETrace[s-1].result
        \*             THEN 1 + F[s-1] ELSE F[s-1]
        \*     IN F[_TEPosition - 1]
    ]

=============================================================================



Parsing and semantic processing can take forever if the trace below is long.
 In this case, it is advised to uncomment the module below to deserialize the
 trace from a generated binary file.

\*
\*---- MODULE Delivery_TETrace ----
\*EXTENDS IOUtils, TLC, Delivery
\*
\*trace == IODeserialize("Delivery_TTrace_1797378384.bin", TRUE)
\*
\*=============================================================================
\*

---- MODULE Delivery_TETrace ----
EXTENDS TLC, Delivery

trace == 
    <<
    ([result |-> "none",owner |-> "old",phase |-> "queued",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> FALSE,ack |-> "none",fault |-> FALSE]),
    ([result |-> "none",owner |-> "old",phase |-> "checked",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> FALSE,ack |-> "none",fault |-> FALSE]),
    ([result |-> "none",owner |-> "old",phase |-> "done",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> FALSE,ack |-> "none",fault |-> FALSE]),
    ([result |-> "none",owner |-> "old",phase |-> "done",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> FALSE,ack |-> "late",fault |-> FALSE]),
    ([result |-> "registered",owner |-> "old",phase |-> "idle",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> TRUE,ack |-> "none",fault |-> FALSE]),
    ([result |-> "waiting",owner |-> "old",phase |-> "queued",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> TRUE,ack |-> "none",fault |-> FALSE]),
    ([result |-> "waiting",owner |-> "old",phase |-> "checked",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> TRUE,ack |-> "none",fault |-> FALSE]),
    ([result |-> "waiting",owner |-> "old",phase |-> "done",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> TRUE,ack |-> "none",fault |-> FALSE]),
    ([result |-> "waiting",owner |-> "old",phase |-> "done",op |-> TRUE,activity |-> FALSE,auth |-> "old",ready |-> TRUE,ack |-> "late",fault |-> FALSE]),
    ([result |-> "waiting",owner |-> "old",phase |-> "done",op |-> FALSE,activity |-> FALSE,auth |-> "old",ready |-> TRUE,ack |-> "late",fault |-> FALSE]),
    ([result |-> "committed",owner |-> "old",phase |-> "idle",op |-> FALSE,activity |-> FALSE,auth |-> "old",ready |-> TRUE,ack |-> "none",fault |-> TRUE])
    >>
----


=============================================================================

---- CONFIG Delivery_TTrace_1797378384 ----
CONSTANTS
    Bug = "unchecked"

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
\* Generated on Wed Dec 16 00:46:24 GMT+1 2026