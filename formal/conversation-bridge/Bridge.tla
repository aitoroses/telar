---- MODULE Bridge ----
EXTENDS Turn
VARIABLES rem, stage, tracked, resident, failed, age, visits, delta, doneRow
bridge == <<rem,stage,tracked,resident,failed,age,visits,delta,doneRow>>
F == Cap - 530 - 1120
M == Cap - 530 - 256
Begin == /\ Start /\ rem \in F..(M+1)
         /\ stage \in {"data","partial"} /\ tracked = TRUE /\ resident = TRUE /\ failed = FALSE
         /\ age = 0 /\ visits = 0 /\ delta = 0 /\ doneRow = FALSE
LF == /\ stage="partial" /\ stage'="data" /\ delta'=1
      /\ UNCHANGED <<rem,tracked,resident,failed,doneRow>>
Data == /\ stage = "data"
        /\ LET stall == Bug = "stall" /\ rem > F /\ rem <= M
               n == IF stall THEN 0 ELSE IF rem <= M THEN rem ELSE M
           IN /\ rem' = rem - n
              /\ delta' = IF stall THEN 0 ELSE n+530+(IF rem<=F THEN 1120 ELSE 256)
              /\ stage' = IF rem<=F THEN "keys" ELSE IF n=rem THEN "seal" ELSE "data"
        /\ UNCHANGED <<tracked,resident,failed,doneRow>>
Pages == <<"seal","keys","items","reduce","pull","finish">>
Page(i) == /\ stage = Pages[i] /\ stage' = Pages[i+1] /\ delta' = Cap
           /\ UNCHANGED <<rem,tracked,resident,failed,doneRow>>
Stop == /\ stage \notin {"drop","end"}
        /\ stage' = "drop" /\ delta' = Cap
        /\ tracked' = (Bug # "forget") /\ doneRow' = (stage = "finish")
        /\ UNCHANGED <<rem,resident,failed>>
DropFail == /\ stage = "drop" /\ ~failed /\ failed' = TRUE /\ delta' = 512
            /\ tracked' = (Bug # "lost")
            /\ UNCHANGED <<stage,rem,resident,doneRow>>
DropOK == /\ stage = "drop" /\ stage' = "end" /\ delta' = 512
          /\ tracked' = FALSE /\ resident' = FALSE /\ UNCHANGED <<rem,failed,doneRow>>
Tick == /\ stage # "end" /\ age < 13
        /\ (LF \/ Data \/ (\E i \in 1..5 : Page(i)) \/ Stop \/ DropFail \/ DropOK)
        /\ age' = age+1 /\ visits' = visits+(IF Bug="starve" THEN 0 ELSE 1)
Run == /\ UNCHANGED <<vars,work>>
       /\ (Tick \/ (stage="end" /\ UNCHANGED bridge))
Progress == /\ age <= 10 /\ (age=10 => stage="end")
            /\ tracked = resident /\ (stage="end" => ~resident)
            /\ delta <= Cap /\ visits=age
            /\ (doneRow => rem=0)
NoComplete == ~(stage="end" /\ failed /\ doneRow /\ age=10)
NoSeal == ~(stage="seal" /\ rem=0)
NoCancel == ~(stage="end" /\ failed /\ ~doneRow /\ rem>0)
====
