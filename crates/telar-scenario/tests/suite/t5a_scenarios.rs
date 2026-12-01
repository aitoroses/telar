#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};
    use telar_scratch::scratch;
    use telar_std::register_validators;

    const GUILD_SPEC: &str = r#"{"format":"telar.spec/1","name":"guild-t5a","governedBy":"decide-as-user","schemas":{"typed-ref":{"kind":"struct","fields":{"kind":{"schema":{"kind":"string","nonEmpty":true}},"id":{"schema":{"kind":"string","nonEmpty":true}},"title":{"schema":{"kind":"string","nonEmpty":true}}}},"brief-opt":{"kind":"struct","fields":{"id":{"schema":{"kind":"string","nonEmpty":true}},"label":{"schema":{"kind":"string","nonEmpty":true}},"consequence":{"schema":{"kind":"string","nonEmpty":true}}}},"std-brief":{"kind":"struct","validator":"telar.std/brief/1","fields":{"headline":{"schema":{"kind":"string","nonEmpty":true}},"context":{"schema":{"kind":"string","nonEmpty":true}},"ask":{"schema":{"kind":"string","nonEmpty":true}},"options":{"schema":{"kind":"array","nonEmpty":true,"item":{"kind":"ref","schema":"brief-opt"}}},"recommendation":{"schema":{"kind":"struct","fields":{"optionId":{"schema":{"kind":"string","nonEmpty":true}},"reason":{"schema":{"kind":"string","nonEmpty":true}}}}},"evidence":{"schema":{"kind":"array","item":{"kind":"ref","schema":"typed-ref"}}},"urgency":{"schema":{"kind":"enum","values":["low","normal","blocking"]}}}},"non-res-op":{"kind":"union","tag":"_tag","variants":{"AcceptScope":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}},"scopeId":{"schema":{"kind":"string","nonEmpty":true}}}},"SetPriority":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}},"level":{"schema":{"kind":"enum","values":["low","normal","high"]}}}}}},"spend-op":{"kind":"union","tag":"_tag","variants":{"ApproveSpend":{"kind":"struct","fields":{"budgetRef":{"schema":{"kind":"string","nonEmpty":true}},"maxUsd":{"schema":{"kind":"number","exclusiveMin":0}}}}}},"pending-op":{"kind":"union","tag":"_tag","variants":{"AcceptScope":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}},"scopeId":{"schema":{"kind":"string","nonEmpty":true}}}},"SetPriority":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}},"level":{"schema":{"kind":"enum","values":["low","normal","high"]}}}},"ApproveSpend":{"kind":"struct","fields":{"budgetRef":{"schema":{"kind":"string","nonEmpty":true}},"maxUsd":{"schema":{"kind":"number","exclusiveMin":0}}}}}},"rec-dec":{"kind":"struct","fields":{"operation":{"schema":{"kind":"ref","schema":"pending-op"}},"outcome":{"schema":{"kind":"enum","values":["approve","reject"]}},"rationale":{"schema":{"kind":"string","nonEmpty":true}},"class":{"schema":{"kind":"enum","values":["decide-as-user","money"]}}}},"conv-open":{"kind":"struct","fields":{"kind":{"schema":{"kind":"enum","values":["subject","person","ritual"]}},"title":{"schema":{"kind":"string","nonEmpty":true}},"doneWhen":{"schema":{"kind":"string","nonEmpty":true}},"area":{"schema":{"kind":"string","nonEmpty":true}},"notes":{"schema":{"kind":"array","item":{"kind":"string","nonEmpty":true}}},"previousCase":{"schema":{"kind":"string","nonEmpty":true},"optional":true}}},"conv-data":{"kind":"struct","fields":{"kind":{"schema":{"kind":"enum","values":["subject","person","ritual"]}},"title":{"schema":{"kind":"string","nonEmpty":true}},"doneWhen":{"schema":{"kind":"string","nonEmpty":true}},"area":{"schema":{"kind":"string","nonEmpty":true}},"escalationQuestion":{"schema":{"kind":"string","nonEmpty":true},"optional":true},"notes":{"schema":{"kind":"array","item":{"kind":"string","nonEmpty":true}}},"decisions":{"schema":{"kind":"array","item":{"kind":"ref","schema":"rec-dec"}}},"pendingOperation":{"schema":{"kind":"ref","schema":"pending-op"},"optional":true},"pendingDecisionClass":{"schema":{"kind":"enum","values":["decide-as-user","money"]},"optional":true},"previousCase":{"schema":{"kind":"string","nonEmpty":true},"optional":true}}},"out-open":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}},"title":{"schema":{"kind":"string","nonEmpty":true}},"doneWhen":{"schema":{"kind":"string","nonEmpty":true}}}},"out-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}},"title":{"schema":{"kind":"string","nonEmpty":true}},"doneWhen":{"schema":{"kind":"string","nonEmpty":true}},"governingDecisions":{"schema":{"kind":"array","item":{"kind":"ref","schema":"rec-dec"}}},"summary":{"schema":{"kind":"string","nonEmpty":true},"optional":true}}},"talking-answer":{"kind":"union","tag":"_tag","variants":{"Note":{"kind":"struct","fields":{"understood":{"schema":{"kind":"string","nonEmpty":true}}}},"Order":{"kind":"struct","fields":{"project":{"schema":{"kind":"string","nonEmpty":true}},"title":{"schema":{"kind":"string","nonEmpty":true}},"doneWhen":{"schema":{"kind":"string","nonEmpty":true}}}},"AskNonReserved":{"kind":"struct","fields":{"brief":{"schema":{"kind":"ref","schema":"std-brief"}},"operation":{"schema":{"kind":"ref","schema":"non-res-op"}}}},"AskSpend":{"kind":"struct","fields":{"brief":{"schema":{"kind":"ref","schema":"std-brief"}},"operation":{"schema":{"kind":"ref","schema":"spend-op"}}}},"DecideNonReserved":{"kind":"struct","fields":{"operation":{"schema":{"kind":"ref","schema":"non-res-op"}},"outcome":{"schema":{"kind":"enum","values":["approve","reject"]}},"rationale":{"schema":{"kind":"string","nonEmpty":true}}}},"DecideSpend":{"kind":"struct","fields":{"operation":{"schema":{"kind":"ref","schema":"spend-op"}},"outcome":{"schema":{"kind":"enum","values":["approve","reject"]}},"rationale":{"schema":{"kind":"string","nonEmpty":true}}}},"CloseRequest":{"kind":"struct","fields":{"reason":{"schema":{"kind":"string","nonEmpty":true}}}}}},"waiting-on-you-answer":{"kind":"union","tag":"_tag","variants":{"UserReply":{"kind":"struct","fields":{"reply":{"schema":{"kind":"string","nonEmpty":true}}}},"ResolveDecision":{"kind":"struct","fields":{"outcome":{"schema":{"kind":"enum","values":["approve","reject"]}},"rationale":{"schema":{"kind":"string","nonEmpty":true}}}}}},"reopen-request":{"kind":"struct","fields":{"reason":{"schema":{"kind":"string","nonEmpty":true}}}},"outcome-answer":{"kind":"union","tag":"_tag","variants":{"OutcomeResult":{"kind":"struct","fields":{"summary":{"schema":{"kind":"string","nonEmpty":true}}}},"LeadEscalation":{"kind":"struct","fields":{"title":{"schema":{"kind":"string","nonEmpty":true}},"doneWhen":{"schema":{"kind":"string","nonEmpty":true}},"area":{"schema":{"kind":"string","nonEmpty":true}},"question":{"schema":{"kind":"string","nonEmpty":true}}}}}},"ask-brief-payload":{"kind":"struct","fields":{"brief":{"schema":{"kind":"ref","schema":"std-brief"}}}}},"classes":{"decide-as-user":{"authorizedRoles":["user"],"delegatedWhenAway":[{"role":"chief-of-staff","forRole":"user"}],"requires":[],"admitsImpossible":false},"money":{"authorizedRoles":["user"],"requires":[],"admitsImpossible":false}},"roles":{"user":{"view":"all"},"chief-of-staff":{"view":"all"},"lead":{"view":"lineage"}},"checks":{},"actions":{},"messages":{"ask-brief":{"payload":"ask-brief-payload","template":"BRIEF {{brief}}","ack":{"kind":"none"}}},"root":"conversation","protocols":{"conversation":{"states":["open","talking","waiting-on-you","closing","closed"],"start":"open","final":["closed"],"data":"conv-data","openData":"conv-open","engineManagedFields":{"decisions":{"default":[],"allowFromParentEffect":false},"pendingOperation":{"allowFromParentEffect":false},"pendingDecisionClass":{"allowFromParentEffect":false},"escalationQuestion":{"allowFromParentEffect":true}},"roleViews":{"chief-of-staff":{"view":"lineage","includePredecessor":true}},"predecessorField":"previousCase","children":["outcome"],"bounds":{"exchanges":{"max":50,"byField":{"field":"area","values":{"alpha":2,"beta":50}},"onLimit":"chief-of-staff"}},"steps":[{"name":"start","from":"open","to":"talking","needs":[],"then":[]},{"name":"exchange","from":"talking","to":"talking","needs":[{"kind":"answer","roles":["chief-of-staff"],"shape":"talking-answer","variants":["Note"]}],"then":[{"kind":"record-data","mode":"append","targetField":"notes","fromAnswerField":"understood"}],"bound":{"ref":"exchanges"}},{"name":"decide-non-reserved","from":"talking","to":"talking","needs":[{"kind":"answer","roles":["user","chief-of-staff"],"shape":"talking-answer","variants":["DecideNonReserved"]},{"kind":"authorization","class":"decide-as-user"}],"then":[{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"operation":{"$answer":"operation"},"outcome":{"$answer":"outcome"},"rationale":{"$answer":"rationale"},"class":{"$literal":"decide-as-user"}}}],"bound":{"ref":"exchanges"}},{"name":"decide-money","from":"talking","to":"talking","needs":[{"kind":"answer","roles":["user","chief-of-staff"],"shape":"talking-answer","variants":["DecideSpend"]},{"kind":"authorization","class":"money"}],"then":[{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"operation":{"$answer":"operation"},"outcome":{"$answer":"outcome"},"rationale":{"$answer":"rationale"},"class":{"$literal":"money"}}}],"bound":{"ref":"exchanges"}},{"name":"order-outcome","from":"talking","to":"talking","needs":[{"kind":"answer","roles":["chief-of-staff"],"shape":"talking-answer","variants":["Order"]}],"then":[{"kind":"open-child","protocol":"outcome","forRole":"lead","seatScopeFromField":"project","dataMap":{"project":{"$answer":"project"},"title":{"$answer":"title"},"doneWhen":{"$answer":"doneWhen"},"governingDecisions":{"$field":"decisions"}}}],"bound":{"ref":"exchanges"}},{"name":"ask-non-reserved","from":"talking","to":"waiting-on-you","needs":[{"kind":"answer","roles":["chief-of-staff"],"shape":"talking-answer","variants":["AskNonReserved"]}],"then":[{"kind":"record-data","mode":"set","targetField":"pendingOperation","value":{"$answer":"operation"}},{"kind":"record-data","mode":"set","targetField":"pendingDecisionClass","value":{"$literal":"decide-as-user"}},{"kind":"emit-message","messageKind":"ask-brief","toRole":"user","payloadMap":{"brief":{"$answer":"brief"}}}],"bound":{"ref":"exchanges"}},{"name":"ask-money","from":"talking","to":"waiting-on-you","needs":[{"kind":"answer","roles":["chief-of-staff"],"shape":"talking-answer","variants":["AskSpend"]}],"then":[{"kind":"record-data","mode":"set","targetField":"pendingOperation","value":{"$answer":"operation"}},{"kind":"record-data","mode":"set","targetField":"pendingDecisionClass","value":{"$literal":"money"}},{"kind":"emit-message","messageKind":"ask-brief","toRole":"user","payloadMap":{"brief":{"$answer":"brief"}}}],"bound":{"ref":"exchanges"}},{"name":"user-answers","from":"waiting-on-you","to":"talking","needs":[{"kind":"answer","roles":["user"],"shape":"waiting-on-you-answer","variants":["UserReply"]}],"then":[{"kind":"record-data","mode":"append","targetField":"notes","fromAnswerField":"reply"}]},{"name":"resolve-pending","from":"waiting-on-you","to":"talking","needs":[{"kind":"answer","roles":["user","chief-of-staff"],"shape":"waiting-on-you-answer","variants":["ResolveDecision"]},{"kind":"authorization","classFromCaseField":"pendingDecisionClass","allowedClasses":["decide-as-user","money"]}],"then":[{"kind":"record-data","mode":"append","targetField":"decisions","valueMap":{"operation":{"$field":"pendingOperation"},"outcome":{"$answer":"outcome"},"rationale":{"$answer":"rationale"},"class":{"$field":"pendingDecisionClass"}}}]},{"name":"begin-close","from":"talking","to":"closing","needs":[{"kind":"answer","roles":["user","chief-of-staff"],"shape":"talking-answer","variants":["CloseRequest"]}],"then":[]},{"name":"reopen-close","from":"closing","to":"talking","needs":[{"kind":"answer","roles":["user","chief-of-staff"],"shape":"reopen-request"}],"then":[],"bound":{"ref":"exchanges"}},{"name":"finish","from":"closing","to":"closed","needs":[{"kind":"children","condition":"ended","allowEmpty":true}],"then":[]}]},"outcome":{"states":["ordered","closed"],"start":"ordered","final":["closed"],"data":"out-data","openData":"out-open","engineManagedFields":{"governingDecisions":{"default":[],"allowFromParentEffect":true},"summary":{"allowFromParentEffect":false}},"children":["conversation"],"steps":[{"name":"escalate","from":"ordered","to":"ordered","needs":[{"kind":"answer","roles":["lead"],"shape":"outcome-answer","variants":["LeadEscalation"]}],"then":[{"kind":"open-child","protocol":"conversation","forRole":"chief-of-staff","dataMap":{"kind":{"$literal":"subject"},"title":{"$answer":"title"},"doneWhen":{"$answer":"doneWhen"},"area":{"$answer":"area"},"escalationQuestion":{"$answer":"question"},"notes":{"$literal":[]}}}],"bound":{"max":3,"onLimit":"lead"}},{"name":"complete","from":"ordered","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"outcome-answer","variants":["OutcomeResult"]},{"kind":"children","condition":"ended","allowEmpty":true}],"then":[{"kind":"record-data","mode":"set","targetField":"summary","fromAnswerField":"summary"}]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    const BRIEF_PARITY: &str =
        include_str!("../../../../docs/design/examples/std-brief-parity.json");

    fn std_reg() -> ValidatorRegistry {
        let mut r = ValidatorRegistry::new();
        register_validators(&mut r);
        r
    }

    fn valid_brief() -> Value {
        let p: Value = serde_json::from_str(BRIEF_PARITY).unwrap();
        p["valid"][0]["payload"].clone()
    }

    fn invalid_brief() -> Value {
        let p: Value = serde_json::from_str(BRIEF_PARITY).unwrap();
        p["invalid"][0]["payload"].clone()
    }

    fn run_guild(id: &str, world: &Value, steps: &Value) -> ScenarioOutcome {
        let bindings = json!({"user": {"by": "all"}, "chief-of-staff": {"by": "all"}});
        run_guild_bound(id, (world, steps), bindings)
    }

    fn run_guild_bound(
        id: &str,
        (world, steps): (&Value, &Value),
        bindings: Value,
    ) -> ScenarioOutcome {
        let mut spec: Value = serde_json::from_str(GUILD_SPEC).unwrap();
        spec["roster"]["bindings"] = bindings;
        let scen = json!({
            "format": "telar.scenario/1",
            "id": id,
            "title": id,
            "spec": spec,
            "world": world,
            "steps": steps
        });
        let loaded = load_scenario_from_str(&scen.to_string(), None, "").unwrap();
        run_loaded_scenario(&loaded, RunOptions::in_memory(std_reg()))
    }

    #[test]
    fn stories_1_2_6_handover_close_and_ritual_predecessor_lineage() {
        let steps = json!([
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "ritual", "title": "Weekly 1", "doneWhen": "done", "area": "beta", "notes": [] }, "as": "r1" } },
            { "input": { "kind": "bind-seat", "binding": "case", "role": "chief-of-staff", "case": "$r1", "as": "cos1" } },
            { "input": { "kind": "answer", "case": "$r1", "seat": "$cos1", "payload": { "_tag": "Note", "understood": "n1" } } },
            { "input": { "kind": "answer", "case": "$r1", "seat": "$cos1", "payload": { "_tag": "Note", "understood": "n2" } } },
            { "input": { "kind": "close-seat", "seat": "$cos1" } },
            {
                "input": { "kind": "bind-seat", "binding": "case", "role": "chief-of-staff", "case": "$r1", "as": "cos2" },
                "expect": { "views": { "$cos2": { "visibleCases": ["$r1"], "caseData": { "$r1": { "notes": ["n1", "n2"] } } } } }
            },
            {
                "input": { "kind": "answer", "case": "$r1", "seat": "$cos2", "payload": { "_tag": "CloseRequest", "reason": "done" } },
                "expect": { "phases": { "$r1": "closed" }, "states": { "$r1": "closed" } }
            },
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "ritual", "title": "Weekly 2", "doneWhen": "done", "area": "beta", "notes": [], "previousCase": "$r1" }, "as": "r2" } },
            {
                "input": { "kind": "bind-seat", "binding": "case", "role": "chief-of-staff", "case": "$r2", "as": "cos_r2" },
                "expect": { "views": { "$cos_r2": { "visibleCases": ["$r1", "$r2"], "caseData": { "$r1": { "notes": ["n1", "n2"] } } } } }
            }
        ]);
        assert_eq!(
            run_guild_bound("guild/stories-1-2-6", (&json!({}), &steps), json!({})),
            ScenarioOutcome::Passed { steps_run: 9 }
        );
    }

    #[test]
    fn story_3_order_to_scoped_lead_no_relay_and_eligibility() {
        let steps = json!([
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "Ship", "doneWhen": "green", "area": "beta", "notes": [] }, "as": "c1" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "user", "as": "u" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "chief-of-staff", "as": "cos" } },
            { "input": { "kind": "bind-seat", "binding": "field", "role": "lead", "field": "project", "value": "alpha", "as": "la" } },
            { "input": { "kind": "bind-seat", "binding": "field", "role": "lead", "field": "project", "value": "beta", "as": "lb" } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$u", "payload": { "_tag": "DecideNonReserved", "operation": { "_tag": "AcceptScope", "project": "beta", "scopeId": "v2" }, "outcome": "approve", "rationale": "ok" } } },
            {
                "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "Order", "project": "beta", "title": "Ship v2", "doneWhen": "tests" } },
                "bind": { "o1": { "kind": "case", "protocol": "outcome", "parent": "$c1", "scope": "beta", "index": -1 } },
                "expect": {
                    "seatDebts": { "$lb": [{ "case": "$o1", "shape": "outcome-answer" }], "$la": [] },
                    "views": { "$lb": { "visibleCases": ["$o1"], "caseData": { "$o1": { "governingDecisions": [{ "outcome": "approve", "class": "decide-as-user" }] } } } },
                    "trail": { "scope": "step", "absent": [{ "kind": "message-recorded" }] }
                }
            },
            {
                "input": { "kind": "answer", "case": "$o1", "seat": "$la", "payload": { "_tag": "OutcomeResult", "summary": "wrong" } },
                "expect": { "result": { "ok": false, "code": "SEAT_NOT_ELIGIBLE" } }
            },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "CloseRequest", "reason": "closing" } }, "expect": { "states": { "$c1": "closing" }, "phases": { "$c1": "open" } } },
            { "input": { "kind": "answer", "case": "$o1", "seat": "$lb", "payload": { "_tag": "OutcomeResult", "summary": "done" } }, "expect": { "phases": { "$o1": "closed", "$c1": "closed" } } }
        ]);
        assert_eq!(
            run_guild_bound(
                "guild/story-3",
                (&json!({}), &steps),
                json!({"user": {"by": "all"}, "chief-of-staff": {"by": "all"}, "lead": {"by": "field", "field": "project"}})
            ),
            ScenarioOutcome::Passed { steps_run: 10 }
        );
    }

    #[test]
    fn story_4_escalation_brief_validation_and_unified_debt() {
        let brief = valid_brief();
        let bad_brief = invalid_brief();
        let steps = json!([
            { "input": { "kind": "open", "protocol": "outcome", "scope": "alpha", "data": { "project": "alpha", "title": "Fix", "doneWhen": "ok" }, "as": "o1" } },
            { "input": { "kind": "bind-seat", "binding": "field", "role": "lead", "field": "project", "value": "alpha", "as": "la" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "user", "as": "u" } },
            {
                "input": { "kind": "answer", "case": "$o1", "seat": "$la", "payload": { "_tag": "LeadEscalation", "title": "Drop v1?", "doneWhen": "decided", "area": "alpha", "question": "Should we drop v1?" } },
                "bind": { "c_esc": { "kind": "case", "protocol": "conversation", "parent": "$o1" } }
            },
            {
                "input": { "kind": "bind-seat", "binding": "case", "role": "chief-of-staff", "case": "$c_esc", "as": "cos_esc" },
                "expect": { "views": { "$cos_esc": { "caseData": { "$c_esc": { "escalationQuestion": "Should we drop v1?", "notes": [] } } } } }
            },
            { "input": { "kind": "answer", "case": "$o1", "seat": "$la", "payload": { "_tag": "OutcomeResult", "summary": "early" } }, "expect": { "result": { "ok": false, "code": "OPEN_CHILDREN_REMAIN" } } },
            { "input": { "kind": "answer", "case": "$c_esc", "seat": "$cos_esc", "payload": { "_tag": "AskNonReserved", "brief": bad_brief, "operation": { "_tag": "AcceptScope", "project": "alpha", "scopeId": "drop" } } }, "expect": { "result": { "ok": false, "code": "INVALID_ANSWER_SHAPE" } } },
            {
                "input": { "kind": "answer", "case": "$c_esc", "seat": "$cos_esc", "payload": { "_tag": "AskNonReserved", "brief": brief, "operation": { "_tag": "AcceptScope", "project": "alpha", "scopeId": "drop" } } },
                "expect": {
                    "debts": {
                        "$c_esc": {
                            "user": { "shape": "waiting-on-you-answer", "variants": ["ResolveDecision", "UserReply"] }
                        },
                        "$o1": { "lead": { "shape": "outcome-answer", "variants": ["LeadEscalation"] } }
                    },
                    "trail": { "scope": "step", "contains": [{ "kind": "message-recorded", "rendered": { "$contains": "BRIEF " } }] }
                }
            },
            { "input": { "kind": "answer", "case": "$c_esc", "seat": "$u", "payload": { "_tag": "UserReply", "reply": "yes drop" } } },
            { "input": { "kind": "answer", "case": "$c_esc", "seat": "$cos_esc", "payload": { "_tag": "CloseRequest", "reason": "done" } } },
            { "input": { "kind": "answer", "case": "$o1", "seat": "$la", "payload": { "_tag": "OutcomeResult", "summary": "done" } }, "expect": { "phases": { "$o1": "closed", "$c_esc": "closed" } } }
        ]);
        assert_eq!(
            run_guild_bound(
                "guild/story-4",
                (&json!({}), &steps),
                json!({"user": {"by": "all"}, "lead": {"by": "field", "field": "project"}})
            ),
            ScenarioOutcome::Passed { steps_run: 11 }
        );
    }

    #[test]
    fn stories_5_7_guards_away_delegation_exclusive_min_and_cascade() {
        let brief = valid_brief();
        let steps = json!([
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "F", "doneWhen": "d", "area": "beta", "notes": [], "decisions": [] } }, "expect": { "result": { "ok": false, "code": "FORBIDDEN_INITIAL_FIELD" } } },
            { "input": { "kind": "open", "protocol": "outcome", "data": { "project": "p", "title": "F", "doneWhen": "d", "governingDecisions": [] } }, "expect": { "result": { "ok": false, "code": "FORBIDDEN_INITIAL_FIELD" } } },
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "S7", "doneWhen": "d", "area": "beta", "notes": [] }, "as": "c1" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "user", "as": "u" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "chief-of-staff", "as": "cos" } },
            { "input": { "kind": "bind-seat", "binding": "case", "role": "lead", "case": "$c1", "as": "l1" } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$l1", "payload": { "_tag": "Note", "understood": "no" } }, "expect": { "result": { "ok": false, "code": "WRONG_ROLE" } } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "AskSpend", "brief": brief, "operation": { "_tag": "ApproveSpend", "budgetRef": "q4", "maxUsd": 0 } } }, "expect": { "result": { "ok": false, "code": "INVALID_ANSWER_SHAPE" } } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "AskSpend", "brief": brief, "operation": { "_tag": "ApproveSpend", "budgetRef": "q4", "maxUsd": 0.01 } } } },
            { "input": { "kind": "role-availability", "role": "user", "available": false, "reason": "away" } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "ResolveDecision", "outcome": "approve", "rationale": "try" } }, "expect": { "result": { "ok": false, "code": "UNAUTHORIZED_CLASS" } } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$u", "payload": { "_tag": "ResolveDecision", "outcome": "approve", "rationale": "yes" } }, "expect": { "states": { "$c1": "talking" } } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "AskNonReserved", "brief": brief, "operation": { "_tag": "SetPriority", "project": "beta", "level": "high" } } } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "ResolveDecision", "outcome": "approve", "rationale": "delegated" } }, "expect": { "trail": { "scope": "step", "contains": [{ "kind": "authorization-recorded", "on_behalf_of": "user" }] } } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "Order", "project": "beta", "title": "O", "doneWhen": "d" } }, "bind": { "o1": { "kind": "case", "protocol": "outcome", "parent": "$c1" } } },
            { "input": { "kind": "cancel", "case": "$c1", "reason": "stop" }, "expect": { "phases": { "$c1": "cancelled", "$o1": "cancelled" } } }
        ]);
        assert_eq!(
            run_guild("guild/stories-5-7", &json!({}), &steps),
            ScenarioOutcome::Passed { steps_run: 16 }
        );
    }

    #[test]
    fn shared_bounds_closing_limit_and_scripted_seats_positive_and_negative() {
        let world_ok = json!({
            "seats": {
                "chief-of-staff": [
                    { "onCase": "$c1", "onShape": "talking-answer", "payload": { "_tag": "Note", "understood": "auto-1" } },
                    { "onCase": "$c1", "onShape": "talking-answer", "payload": { "_tag": "Note", "understood": "auto-2" } },
                    { "onCase": "$c1", "onShape": "bound-resolution", "payload": { "_tag": "Hold", "rationale": "done" } }
                ]
            }
        });
        let steps_ok = json!([
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "Auto", "doneWhen": "d", "area": "alpha", "notes": [] }, "as": "c1" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "chief-of-staff", "as": "cos" }, "expect": { "data": { "$c1": { "notes": ["auto-1", "auto-2"] } } } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "Note", "understood": "over" } }, "expect": { "result": { "ok": false, "code": "BOUND_REACHED" }, "debts": { "$c1": { "chief-of-staff": { "shape": "bound-resolution", "reason": "bound-reached" } } } } },
            { "input": { "kind": "clock", "advanceMs": 1000 }, "expect": { "trail": { "scope": "step", "contains": [{ "kind": "bound-resolved", "resolution": "hold" }] } } },
            { "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "CloseRequest", "reason": "finish" } }, "expect": { "phases": { "$c1": "closed" } } }
        ]);
        let mut spec: Value = serde_json::from_str(GUILD_SPEC).unwrap();
        spec["roster"]["bindings"] = json!({"chief-of-staff": {"by": "all"}});
        let scen = json!({ "format": "telar.scenario/1", "id": "guild/world-seats", "title": "seats", "spec": spec, "world": world_ok, "steps": steps_ok });
        let loaded = load_scenario_from_str(&scen.to_string(), None, "").unwrap();
        let dir = scratch("t5a_world_seats").unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let files =
            FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap())
                .unwrap();
        let opts = RunOptions::in_memory(std_reg()).with_trail(&files, "trail.sqlite");
        assert_eq!(
            run_loaded_scenario(&loaded, opts),
            ScenarioOutcome::Passed { steps_run: 5 }
        );
        let bad_world = json!({ "seats": { "chief-of-staff": [{ "onCase": "$c1", "payload": { "_tag": "Bogus" } }] } });
        let bad_steps = json!([
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "Bad", "doneWhen": "d", "area": "alpha", "notes": [] }, "as": "c1" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "chief-of-staff", "as": "cos" } }
        ]);
        assert!(matches!(
            run_guild("guild/world-seats-bad", &bad_world, &bad_steps),
            ScenarioOutcome::Failed { .. }
        ));
    }

    #[test]
    fn per_scope_bounds_closing_hold_cancelled_child_and_beta_50() {
        let brief = valid_brief();
        let steps = json!([
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "A", "doneWhen": "d", "area": "alpha", "notes": [] }, "as": "a1" } },
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "B", "doneWhen": "d", "area": "beta", "notes": [] }, "as": "b1" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "chief-of-staff", "as": "cos" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "user", "as": "u" } },
            { "input": { "kind": "answer", "case": "$a1", "seat": "$cos", "payload": { "_tag": "Order", "project": "alpha", "title": "O", "doneWhen": "d" } }, "bind": { "o1": { "kind": "case", "protocol": "outcome", "parent": "$a1" } } },
            { "input": { "kind": "answer", "case": "$a1", "seat": "$cos", "payload": { "_tag": "AskNonReserved", "brief": brief, "operation": { "_tag": "AcceptScope", "project": "alpha", "scopeId": "s" } } } },
            { "input": { "kind": "answer", "case": "$a1", "seat": "$u", "payload": { "_tag": "UserReply", "reply": "ok" } } },
            { "input": { "kind": "answer", "case": "$a1", "seat": "$cos", "payload": { "_tag": "CloseRequest", "reason": "c" } }, "expect": { "states": { "$a1": "closing" } } },
            { "input": { "kind": "answer", "case": "$a1", "seat": "$cos", "payload": { "reason": "reopen" } }, "expect": { "result": { "ok": false, "code": "BOUND_REACHED" }, "trail": { "scope": "step", "contains": [{ "kind": "bound-limit-reached", "case": "$a1" }] } } },
            { "input": { "kind": "answer", "case": "$a1", "seat": "$cos", "payload": { "_tag": "Hold", "rationale": "wait child" } } },
            { "input": { "kind": "cancel", "case": "$o1", "reason": "drop" }, "expect": { "phases": { "$o1": "cancelled", "$a1": "closed" } } },
            { "input": { "kind": "answer", "case": "$b1", "seat": "$cos", "payload": { "_tag": "Note", "understood": "1" } } },
            { "input": { "kind": "answer", "case": "$b1", "seat": "$cos", "payload": { "_tag": "Note", "understood": "2" } } },
            { "input": { "kind": "answer", "case": "$b1", "seat": "$cos", "payload": { "_tag": "Note", "understood": "3" } }, "expect": { "data": { "$b1": { "notes": ["1", "2", "3"] } } } }
        ]);
        assert_eq!(
            run_guild("guild/bounds-and-closing", &json!({}), &steps),
            ScenarioOutcome::Passed { steps_run: 14 }
        );
    }

    fn run_scripted_drain_count(total_replies: usize, tag: &str) {
        let spec: Value = serde_json::from_str(
            r#"{"format":"telar.spec/1","name":"drain","governedBy":"p","schemas":{"d":{"kind":"struct","fields":{}},"r":{"kind":"union","tag":"_tag","variants":{"Repeat":{"kind":"struct","fields":{}},"Leave":{"kind":"struct","fields":{}}}}},"classes":{"p":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"w","protocols":{"w":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"again","from":"open","to":"open","needs":[{"kind":"answer","roles":["actor"],"shape":"r","variants":["Repeat"]}],"then":[],"bound":{"max":300,"onLimit":"actor"}},{"name":"leave","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"r","variants":["Leave"]}],"then":[]}]}},"roster":{"seating":{},"bindings":{"actor":{"by":"all"}},"caps":{},"grants":{}}}"#,
        )
        .unwrap();
        let mut replies: Vec<Value> = (0..total_replies.saturating_sub(1))
            .map(|_| json!({ "onCase": "$c", "payload": { "_tag": "Repeat" } }))
            .collect();
        replies.push(json!({ "onCase": "$c", "payload": { "_tag": "Leave" } }));
        let scen = json!({
            "format": "telar.scenario/1",
            "id": tag,
            "title": tag,
            "spec": spec,
            "world": { "seats": { "actor": replies } },
            "steps": [
                { "input": { "kind": "open", "protocol": "w", "as": "c" } },
                { "input": { "kind": "bind-seat", "role": "actor", "binding": "all", "as": "s" }, "expect": { "phases": { "$c": "closed" } } }
            ]
        });
        let loaded = load_scenario_from_str(&scen.to_string(), None, "").unwrap();
        let dir = scratch(tag).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        assert_eq!(
            run_loaded_scenario(
                &loaded,
                RunOptions::in_memory(ValidatorRegistry::new()).with_trail(&files, "trail.sqlite")
            ),
            ScenarioOutcome::Passed { steps_run: 2 }
        );
    }

    #[test]
    fn f11_scripted_drain_handles_256_and_more_replies_with_replay() {
        run_scripted_drain_count(256, "t5a_f11_drain_256");
        run_scripted_drain_count(260, "t5a_f11_drain_260");
    }

    #[test]
    fn f12_explicit_and_scripted_invalid_answers_preserve_paths_and_brief_errors() {
        let bad_brief = invalid_brief();
        let steps = json!([
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "F12", "doneWhen": "d", "area": "beta", "notes": [] }, "as": "c1" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "chief-of-staff", "as": "cos" } },
            {
                "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "Note", "understood": 2 } },
                "expect": { "result": { "ok": false, "code": "INVALID_ANSWER_SHAPE", "reasonContains": "understood" } }
            },
            {
                "input": { "kind": "answer", "case": "$c1", "seat": "$cos", "payload": { "_tag": "AskNonReserved", "brief": bad_brief, "operation": { "_tag": "AcceptScope", "project": "beta", "scopeId": "s" } } },
                "expect": { "result": { "ok": false, "code": "INVALID_ANSWER_SHAPE", "reasonContains": "brief" } }
            }
        ]);
        assert_eq!(
            run_guild("guild/f12-explicit", &json!({}), &steps),
            ScenarioOutcome::Passed { steps_run: 4 }
        );
        let bad_world = json!({ "seats": { "chief-of-staff": [{ "onCase": "$c1", "payload": { "_tag": "Note", "understood": 2 } }] } });
        let bad_steps = json!([
            { "input": { "kind": "open", "protocol": "conversation", "data": { "kind": "subject", "title": "F12s", "doneWhen": "d", "area": "beta", "notes": [] }, "as": "c1" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "chief-of-staff", "as": "cos" } }
        ]);
        let ScenarioOutcome::Failed { failures } =
            run_guild("guild/f12-scripted", &bad_world, &bad_steps)
        else {
            panic!("expected scripted failure");
        };
        assert_eq!(failures[0].check, "world.seats.chief-of-staff[0].payload");
        assert!(failures[0].message.contains("understood"));
    }
}
