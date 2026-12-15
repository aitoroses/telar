---- MODULE Turn ----
EXTENDS Delivery, Naturals
CONSTANT Case
VARIABLES pc, left, used, turn, sibling, checked, partial, source, mixed, passed
work == <<pc,left,used,turn,sibling,checked,partial,source,mixed,passed>>
Cap == 262144
Start == /\ Init
         /\ pc = CASE Case = "resume" -> "service"
                     [] Case = "tail" -> "buffer"
                     [] Case = "focus" -> "endpoint"
                     [] OTHER -> "seed"
         /\ left = CASE Case = "resume" -> 524289
                       [] Case = "pair" -> 320136
                       [] Case = "first" -> 300000
                       [] Case = "overflow" -> 524289
                       [] OTHER -> 0
         /\ used = 0 /\ turn = 0 /\ sibling = 0 /\ checked = 0
         /\ source = 0 /\ partial = 0 /\ mixed = FALSE /\ passed = FALSE
Spend(n,p) == /\ left' = left - n /\ used' = used + n /\ pc' = p
              /\ UNCHANGED <<turn,sibling,checked,source,partial,mixed,passed>>
Register == /\ pc = "service" /\ Spend(Cap,"pump")
Pump == /\ pc = "pump"
        /\ LET n == IF Bug = "double" THEN Cap ELSE Cap - used
           IN Spend(IF left < n THEN left ELSE n,"yield")
Seed == /\ pc = "seed"
        /\ LET n == IF Bug = "estimate" \/ left <= Cap THEN left ELSE Cap
           IN Spend(n,"yield")
Yield == /\ pc = "yield" /\ turn < 8
         /\ sibling' = sibling + (IF Bug = "starve" /\ turn > 0 THEN 0 ELSE 1) /\ turn' = turn + 1 /\ used' = 0
         /\ pc' = CASE Case = "tail" -> (IF passed THEN "endpoint" ELSE IF checked = 3 THEN "consume" ELSE "verify")
                       [] left > 0 -> (IF Case = "resume" THEN "pump" ELSE "seed")
                       [] Case = "overflow" /\ ~passed -> "fallback"
                       [] OTHER -> "endpoint"
         /\ UNCHANGED <<left,checked,source,partial,mixed,passed>>
Fallback == /\ pc = "fallback" /\ pc' = "yield" /\ passed' = TRUE
            /\ used' = Cap /\ UNCHANGED <<turn,sibling,left,checked,source,partial,mixed>>
Buffer == /\ pc = "buffer" /\ pc' = "rewrite" /\ partial' = 1 /\ source' = 1
          /\ used' = Cap /\ UNCHANGED <<left,turn,sibling,checked,mixed,passed>>
Rewrite == /\ pc = "rewrite" /\ source' = 2 /\ pc' = "yield"
           /\ UNCHANGED <<left,turn,sibling,checked,partial,used,mixed,passed>>
Verify(who) == /\ pc = "verify" /\ checked < 3 /\ checked' = IF Bug = "repeat" /\ checked = 2 THEN 0 ELSE checked+1
               /\ pc' = IF checked = 2 THEN who ELSE "yield"
               /\ partial' = IF checked < 2 \/ (who = "send" /\ Bug = "spill") THEN partial ELSE 0
               /\ used' = IF checked = 2 THEN 1 ELSE Cap
               /\ UNCHANGED <<left,turn,sibling,source,mixed,passed>>
Verified == /\ pc \in {"send","tail"} /\ pc' = "yield"
            /\ UNCHANGED <<left,used,turn,sibling,checked,source,partial,mixed,passed>>
Consume == /\ pc = "consume" /\ pc' = "yield"
           /\ passed' = TRUE /\ used' = Cap
           /\ mixed' = (partial # 0 /\ partial # source)
           /\ UNCHANGED <<left,turn,sibling,source,partial,checked>>
Advance == Register \/ Pump \/ Seed \/ Yield \/ Fallback \/ Buffer \/ Rewrite
           \/ Verify("send") \/ Verify("tail") \/ Verified \/ Consume
Step == (Advance /\ UNCHANGED vars) \/ (pc = "endpoint" /\ Next /\ UNCHANGED work)
Bound == /\ Safe /\ used <= Cap /\ sibling = turn /\ turn <= 5
         /\ (pc = "endpoint" => (left = 0 /\ (Case \in {"overflow","tail"} => passed)))
         /\ ~(mixed /\ phase \in {"partial","done","idle"})
NoDelivery == ~(pc = "endpoint" /\ result = "registered")
NoReadyBeforeReset == ~(result = "registered" /\ auth = "reset")
NoResetBeforeWrite == ~(phase = "checked" /\ auth = "reset" /\ ~ready)
NoCut == ~(phase = "closed" /\ result = "aborted")
====
