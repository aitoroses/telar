#[cfg(test)]
mod tests {
    use super::super::fixture::fixture_store;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        DebtSubject::State, Engine, EngineError, RoleAvailability, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, InstallationSpec, NonEmptyString, ProtocolName, RoleName,
        SpecProblemKind, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        Entry, EvidenceRef, Fact, MemoryTrailStore, StoredEntry, StoredProvenance,
        StoredSpecArtifact, TrailStore,
    };
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    #[derive(Clone, Copy)]
    enum EvidenceRule {
        With,
        Without,
    }

    fn to_map(val: &Value) -> DataMap {
        let ExactJson::Object(map) = parse_exact_json(&val.to_string()).unwrap() else {
            panic!("expected object");
        };
        map
    }

    fn base_schemas() -> Value {
        let str_req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let str_opt = json!({"schema": {"kind": "string", "nonEmpty": true}, "optional": true});
        let ref_item = json!({
            "kind": "struct",
            "fields": {"kind": str_req, "id": str_opt, "url": str_opt, "title": str_opt}
        });
        let decision = json!({
            "kind": "struct",
            "fields": {
                "decision": str_req,
                "evidence": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "ev-ref"}}}
            }
        });
        let decide = json!({
            "kind": "struct",
            "fields": {
                "decisions": {"schema": {"kind": "array", "item": {"kind": "ref", "schema": "decision"}}},
                "source": {"schema": {"kind": "ref", "schema": "ev-ref"}, "optional": true}
            }
        });
        json!({
            "ev-ref": ref_item,
            "decision": decision,
            "case-data": {"kind": "struct", "fields": {}},
            "ans": {
                "kind": "union",
                "tag": "_tag",
                "variants": {"Spend": decide, "Routine": decide, "AwayOp": decide, "SourceOp": decide}
            }
        })
    }

    fn spec_classes(rule: EvidenceRule) -> Value {
        let mut money =
            json!({"authorizedRoles": ["owner"], "requires": [], "admitsImpossible": false});
        let mut sourced =
            json!({"authorizedRoles": ["owner"], "requires": [], "admitsImpossible": false});
        if matches!(rule, EvidenceRule::With) {
            money["delegatedWithEvidence"] = json!([{
                "role": "proxy",
                "forRole": "owner",
                "field": "decisions/*/evidence",
                "kinds": ["user-message"]
            }]);
            sourced["delegatedWithEvidence"] = json!([{
                "role": "proxy",
                "forRole": "owner",
                "field": "source",
                "kinds": ["user-message"]
            }]);
        }
        json!({
            "money": money,
            "ops": {"authorizedRoles": ["proxy"], "requires": [], "admitsImpossible": false},
            "away-only": {
                "authorizedRoles": ["owner"],
                "delegatedWhenAway": [{"role": "proxy", "forRole": "owner"}],
                "requires": [],
                "admitsImpossible": false
            },
            "sourced": sourced
        })
    }

    fn spec_value(rule: EvidenceRule) -> Value {
        let ans = |roles: &[&str], tag: &str| json!({"kind": "answer", "roles": roles, "shape": "ans", "variants": [tag]});
        let roles = &["owner", "proxy"];
        json!({
            "format": "telar.spec/1",
            "name": "evidence-delegation-test",
            "schemas": base_schemas(),
            "classes": spec_classes(rule),
            "roles": {"owner": {"view": "all"}, "proxy": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "case-data",
                    "children": [],
                    "steps": [
                        {"name": "spend", "from": "open", "to": "done", "needs": [ans(roles, "Spend"), {"kind": "authorization", "class": "money"}], "then": []},
                        {"name": "routine", "from": "open", "to": "done", "needs": [ans(roles, "Routine"), {"kind": "authorization", "class": "ops"}], "then": []},
                        {"name": "away-op", "from": "open", "to": "done", "needs": [ans(roles, "AwayOp"), {"kind": "authorization", "class": "away-only"}], "then": []},
                        {"name": "source-op", "from": "open", "to": "done", "needs": [ans(roles, "SourceOp"), {"kind": "authorization", "class": "sourced"}], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"owner": {"by": "all"}, "proxy": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    struct World {
        eng: Eng,
        case: CaseId,
        owner: SeatId,
        proxy: SeatId,
    }

    fn boot(rule: EvidenceRule) -> World {
        let spec = InstallationSpec::from_json(&spec_value(rule).to_string()).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let eval: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            clock,
            ValidatorRegistry::new(),
            (eval, None),
        )
        .unwrap();
        let proto = ProtocolName::new("work").unwrap();
        let case = eng.open_case(&proto, BTreeMap::new()).unwrap().case_id;
        let owner = eng
            .bind_seat(RoleName::new("owner").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let proxy = eng
            .bind_seat(RoleName::new("proxy").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        World {
            eng,
            case,
            owner,
            proxy,
        }
    }

    fn submit(
        eng: &mut Eng,
        case: &CaseId,
        seat: &SeatId,
        payload: &Value,
    ) -> Result<Vec<Entry>, EngineError> {
        let map = to_map(payload);
        let admitted = eng.admit_answer(case, seat, State, &map)?;
        eng.submit_answer(seat, admitted)
    }

    fn trail_len(eng: &Eng) -> usize {
        eng.store().read_all().unwrap().len()
    }

    type AuthRecord = (Option<RoleName>, Vec<EvidenceRef>);

    fn find_auth(entries: &[Entry]) -> Option<AuthRecord> {
        entries.iter().find_map(|entry| {
            if let Fact::AuthorizationRecorded {
                on_behalf_of,
                evidence,
                ..
            } = entry.fact()
            {
                Some((on_behalf_of.clone(), evidence.clone()))
            } else {
                None
            }
        })
    }

    #[test]
    fn evidence_delegation_refused_without_reference() {
        let mut w = boot(EvidenceRule::With);
        let proxy_variants: Vec<String> = w
            .eng
            .seat_debts(&w.proxy)
            .into_iter()
            .flat_map(|d| d.variants().unwrap_or_default().to_vec())
            .collect();
        assert!(proxy_variants.iter().any(|v| v == "Spend"));

        let before = trail_len(&w.eng);
        let err = submit(
            &mut w.eng,
            &w.case,
            &w.proxy,
            &json!({"_tag": "Spend", "decisions": [{"decision": "approve", "evidence": []}]}),
        )
        .unwrap_err();
        assert_eq!(err.code(), "MISSING_AUTHORIZATION_EVIDENCE");
        let refusal = err.to_refusal();
        assert!(refusal.message().contains("decisions/*/evidence"));
        assert!(refusal.message().contains("user-message"));
        assert!(refusal.fix().contains("decisions/*/evidence"));
        assert!(refusal.fix().contains("user-message"));
        assert_eq!(trail_len(&w.eng), before);
    }

    #[test]
    fn evidence_delegation_admitted_with_reference() {
        let mut w = boot(EvidenceRule::With);
        let before = trail_len(&w.eng);
        for bad in [
            json!({"kind": "file", "id": "README.md"}),
            json!({"kind": "user-message", "id": "   "}),
            json!({"kind": "user-message", "id": "\u{0085}"}),
        ] {
            let err = submit(
                &mut w.eng,
                &w.case,
                &w.proxy,
                &json!({"_tag": "Spend", "decisions": [{"decision": "approve", "evidence": [bad]}]}),
            )
            .unwrap_err();
            assert_eq!(err.code(), "MISSING_AUTHORIZATION_EVIDENCE");
            assert_eq!(trail_len(&w.eng), before);
        }

        let entries = submit(
            &mut w.eng,
            &w.case,
            &w.proxy,
            &json!({"_tag": "Spend", "decisions": [{"decision": "approve", "evidence": [{"kind": "user-message", "id": "msg-42", "url": "https://chat.example/m/42", "title": "Approved"}]}]}),
        )
        .unwrap();
        let expected_ref = EvidenceRef::new(
            NonEmptyString::new("user-message").unwrap(),
            Some(NonEmptyString::new("msg-42").unwrap()),
            Some(NonEmptyString::new("https://chat.example/m/42").unwrap()),
        );
        assert_eq!(
            find_auth(&entries),
            Some((Some(RoleName::new("owner").unwrap()), vec![expected_ref]))
        );
        replay_from_store(w.eng.store(), &ValidatorRegistry::new()).unwrap();
    }

    fn assert_direct_and_routine_unchanged() {
        let mut direct = boot(EvidenceRule::With);
        let entries = submit(
            &mut direct.eng,
            &direct.case,
            &direct.owner,
            &json!({"_tag": "Spend", "decisions": []}),
        )
        .unwrap();
        let direct_auth = entries
            .iter()
            .find(|e| matches!(e.fact(), Fact::AuthorizationRecorded { .. }))
            .unwrap();
        assert_eq!(find_auth(&entries), Some((None, Vec::new())));
        assert!(
            !direct_auth
                .to_stored()
                .payload
                .to_json_string()
                .contains("\"evidence\"")
        );

        let mut routine = boot(EvidenceRule::With);
        let entries = submit(
            &mut routine.eng,
            &routine.case,
            &routine.proxy,
            &json!({"_tag": "Routine", "decisions": []}),
        )
        .unwrap();
        assert_eq!(find_auth(&entries), Some((None, Vec::new())));
    }

    #[test]
    fn evidence_delegation_leaves_other_decisions_unchanged() {
        assert_direct_and_routine_unchanged();

        let mut away = boot(EvidenceRule::With);
        away.eng
            .set_role_availability(
                RoleName::new("owner").unwrap(),
                RoleAvailability::Away,
                None,
            )
            .unwrap();
        let entries = submit(
            &mut away.eng,
            &away.case,
            &away.proxy,
            &json!({"_tag": "AwayOp", "decisions": []}),
        )
        .unwrap();
        assert_eq!(
            find_auth(&entries),
            Some((Some(RoleName::new("owner").unwrap()), Vec::new()))
        );

        let mut sourced = boot(EvidenceRule::With);
        let entries = submit(
            &mut sourced.eng,
            &sourced.case,
            &sourced.proxy,
            &json!({"_tag": "SourceOp", "decisions": [], "source": {"kind": "user-message", "url": "https://chat.example/m/99"}}),
        )
        .unwrap();
        let (_, refs) = find_auth(&entries).unwrap();
        assert_eq!(refs.len(), 1);
    }

    #[test]
    fn authorization_without_evidence_replays_identically() {
        let without =
            InstallationSpec::from_json(&spec_value(EvidenceRule::Without).to_string()).unwrap();
        let mut raw_without = spec_value(EvidenceRule::Without);
        raw_without["classes"]["money"]
            .as_object_mut()
            .unwrap()
            .remove("delegatedWithEvidence");
        let reparsed = InstallationSpec::from_json(&raw_without.to_string()).unwrap();
        assert_eq!(
            without.version().cases_hash(),
            reparsed.version().cases_hash()
        );

        let stored = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000001"),
            at_ms: 100,
            spec_version: without.version().cases_hash().as_str().to_owned(),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("authorize"),
            },
            kind: String::from("authorization-recorded"),
            payload: parse_exact_json(
                r#"{"by_role":"owner","by_seat":"s-000001","case_id":"c-000001","class":"money"}"#,
            )
            .unwrap(),
        };
        let checked = StoredEntry::check(stored).unwrap();
        assert!(
            !checked
                .to_stored()
                .payload
                .to_json_string()
                .contains("\"evidence\"")
        );

        let legacy = fixture_store(include_str!(
            "../fixtures/v3_3_0-any-auth-shortcircuit-trail.json"
        ));
        replay_from_store(&legacy, &ValidatorRegistry::new()).unwrap();
    }

    #[test]
    fn tampered_authorization_evidence_fails_replay() {
        let mut w = boot(EvidenceRule::With);
        submit(
            &mut w.eng,
            &w.case,
            &w.proxy,
            &json!({"_tag": "Spend", "decisions": [{"decision": "approve", "evidence": [{"kind": "user-message", "id": "msg-42"}]}]}),
        )
        .unwrap();
        let spec_hash = w.eng.cases_spec().cases_hash().as_str().to_owned();
        let artifact = StoredSpecArtifact {
            cases_hash: spec_hash,
            canonical_json: w.eng.cases_spec().canonical_cases_json().to_owned(),
            stored_at_ms: 1_000,
        };
        let entries: Vec<StoredEntry> = w
            .eng
            .store()
            .read_all()
            .unwrap()
            .into_iter()
            .map(|mut stored| {
                if stored.kind == "authorization-recorded" {
                    stored.payload = parse_exact_json(
                        r#"{"by_role":"proxy","by_seat":"s-000002","case_id":"c-000001","class":"money","evidence":[{"id":"msg-forged","kind":"user-message"}],"on_behalf_of":"owner"}"#,
                    )
                    .unwrap();
                }
                stored
            })
            .collect();
        let tampered = MemoryTrailStore::from_parts(vec![artifact], entries);
        assert!(replay_from_store(&tampered, &ValidatorRegistry::new()).is_err());
    }

    #[test]
    fn forged_authorization_before_answer_fails_replay() {
        let mut w = boot(EvidenceRule::With);
        submit(
            &mut w.eng,
            &w.case,
            &w.proxy,
            &json!({"_tag": "Spend", "decisions": [{"decision": "approve", "evidence": [{"kind": "user-message", "id": "msg-42"}]}]}),
        )
        .unwrap();
        let artifact = StoredSpecArtifact {
            cases_hash: w.eng.cases_spec().cases_hash().as_str().to_owned(),
            canonical_json: w.eng.cases_spec().canonical_cases_json().to_owned(),
            stored_at_ms: 1_000,
        };
        let mut entries: Vec<StoredEntry> = w.eng.store().read_all().unwrap();
        let ans_idx = entries
            .iter()
            .position(|e| e.kind == "answer-recorded")
            .unwrap();
        let auth_idx = entries
            .iter()
            .position(|e| e.kind == "authorization-recorded")
            .unwrap();
        entries[ans_idx].payload = parse_exact_json(
            r#"{"case_id":"c-000001","payload":{"_tag":"Spend","decisions":[{"decision":"approve","evidence":[]}]},"role":"proxy","seat_id":"s-000002","shape":"ans"}"#,
        )
        .unwrap();
        entries.swap(ans_idx, auth_idx);
        let (first_seq, second_seq) = (entries[ans_idx].seq, entries[auth_idx].seq);
        entries[ans_idx].seq = second_seq;
        entries[auth_idx].seq = first_seq;
        let forged = MemoryTrailStore::from_parts(vec![artifact], entries);
        assert!(replay_from_store(&forged, &ValidatorRegistry::new()).is_err());
    }

    fn assert_invalid_delegation(entries: Value) {
        let mut raw = spec_value(EvidenceRule::With);
        raw["classes"]["money"]["delegatedWithEvidence"] = entries;
        let errs = InstallationSpec::from_json(&raw.to_string()).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.path.contains("delegatedWithEvidence")),
            "{errs:?}"
        );
    }

    #[test]
    fn spec_rejects_invalid_evidence_delegation() {
        assert_invalid_delegation(
            json!([{"role": "owner", "forRole": "owner", "field": "decisions/*/evidence", "kinds": ["user-message"]}]),
        );
        assert_invalid_delegation(
            json!([{"role": "owner", "forRole": "proxy", "field": "decisions/*/evidence", "kinds": ["user-message"]}]),
        );
        assert_invalid_delegation(json!([
            {"role": "proxy", "forRole": "owner", "field": "decisions/*/evidence", "kinds": ["user-message"]},
            {"role": "proxy", "forRole": "owner", "field": "source", "kinds": ["user-message"]}
        ]));
        assert_invalid_delegation(
            json!([{"role": "proxy", "forRole": "owner", "field": "decisions..evidence", "kinds": ["user-message"]}]),
        );
        assert_invalid_delegation(
            json!([{"role": "proxy", "forRole": "owner", "field": "decisions/ /evidence", "kinds": ["user-message"]}]),
        );
        assert_invalid_delegation(
            json!([{"role": "proxy", "forRole": "owner", "field": "decisions/ evidence", "kinds": ["user-message"]}]),
        );
        assert_invalid_delegation(
            json!([{"role": "proxy", "forRole": "owner", "field": "decisions/\u{0085}/evidence", "kinds": ["user-message"]}]),
        );
        assert_invalid_delegation(
            json!([{"role": "proxy", "forRole": "owner", "field": "decisions/\u{0085}evidence", "kinds": ["user-message"]}]),
        );
        assert_invalid_delegation(
            json!([{"role": "proxy", "forRole": "owner", "field": "decisions/*/evidence", "kinds": []}]),
        );
        assert_invalid_delegation(
            json!([{"role": "proxy", "forRole": "owner", "field": "decisions/*/evidence", "kinds": ["   "]}]),
        );
        assert_invalid_delegation(
            json!([{"role": "proxy", "forRole": "owner", "field": "decisions/*/evidence", "kinds": ["\u{0085}"]}]),
        );
    }

    #[test]
    fn binding_check_covers_evidence_delegated_role() {
        let mut raw = spec_value(EvidenceRule::With);
        raw["protocols"]["work"]["steps"] = json!([{
            "name": "spend",
            "from": "open",
            "to": "done",
            "needs": [
                {"kind": "answer", "roles": ["owner"], "shape": "ans", "variants": ["Spend"]},
                {"kind": "authorization", "class": "money"}
            ],
            "then": []
        }]);
        raw["roster"]["bindings"]["proxy"] = json!({"by": "field", "field": "missingField"});
        let errs = InstallationSpec::from_json(&raw.to_string()).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.path == "roster.bindings.proxy.field"
                    && e.kind == SpecProblemKind::BindingFieldNotRequiredString
            }),
            "{errs:?}"
        );
    }
}
