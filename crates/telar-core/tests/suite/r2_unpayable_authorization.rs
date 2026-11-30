#![cfg(test)]

use telar_core::trail::MemoryTrailStore;

mod tests {
    use super::MemoryTrailStore;
    use serde_json::{Value, json};
    use telar_core::case::{CasePhase, DebtSubject, Engine, replay_from_store};
    use telar_core::protocol::{
        CaseId, CasesSpec, DataMap, InstallationSpec, NamespacedName, SpecProblem, SpecProblemKind,
        StateName, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::SeatId;
    use telar_core::trail::TrailStore;
    use telar_core::trail::{StoredEntry, StoredProvenance, StoredSpecArtifact};
    use telar_core::world::{Clock, NoEvaluators, TimestampMs};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"r2-guild-shape","governedBy":"decide-as-user","schemas":{"outcome-data":{"kind":"struct","fields":{"pendingClass":{"schema":{"kind":"enum","values":["ops","money"]}}}},"outcome-open":{"kind":"struct","fields":{}},"outcome-ans":{"kind":"union","tag":"_tag","variants":{"Finish":{"kind":"struct","fields":{}},"CloseDespiteRegression":{"kind":"struct","fields":{}}}}},"classes":{"decide-as-user":{"authorizedRoles":["user","chief-of-staff"],"requires":[],"admitsImpossible":false},"ops":{"authorizedRoles":["chief-of-staff"],"requires":[],"admitsImpossible":false},"money":{"authorizedRoles":["user"],"requires":[],"admitsImpossible":false}},"roles":{"user":{"view":"all"},"chief-of-staff":{"view":"all"},"lead":{"view":"lineage"}},"checks":{},"actions":{},"messages":{},"root":"outcome","protocols":{"outcome":{"states":["reviewing","closed"],"start":"reviewing","final":["closed"],"data":"outcome-data","openData":"outcome-open","engineManagedFields":{"pendingClass":{"default":"ops","allowFromParentEffect":false}},"children":[],"steps":[{"name":"finish","from":"reviewing","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"outcome-ans","variants":["Finish"]}],"then":[]},{"name":"close-despite-regression","from":"reviewing","to":"closed","needs":[{"kind":"answer","roles":["lead"],"shape":"outcome-ans","variants":["CloseDespiteRegression"]},{"kind":"authorization","class":"decide-as-user"}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    struct FixedClock(i64);
    impl Clock for FixedClock {
        fn now_utc_ms(&self) -> TimestampMs {
            TimestampMs::new(self.0)
        }
    }

    fn base_spec() -> Value {
        serde_json::from_str(SPEC).unwrap()
    }

    fn admit(val: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&val.to_string())?.admit()
    }

    fn assert_unpayable(errs: &[SpecProblem], path: &str, step: &str, class: &str) {
        let matched = errs.iter().find(|e| {
            e.kind == SpecProblemKind::UnpayableAuthorization
                && e.kind.code() == "UNPAYABLE_AUTHORIZATION"
                && e.path == path
                && e.message.contains("UNPAYABLE_AUTHORIZATION")
                && e.message.contains(step)
                && e.message.contains(class)
        });
        assert!(
            matched.is_some(),
            "expected UNPAYABLE_AUTHORIZATION at {path} naming {step} and {class}, got {errs:?}"
        );
    }

    fn stored_entry(
        (seq, batch_id, id): (u64, &str, &str),
        (case_id, spec_version): (Option<&str>, &str),
        (method, kind): (&str, &str),
        payload: &Value,
    ) -> StoredEntry {
        StoredEntry {
            seq: Some(seq),
            batch_id: batch_id.to_owned(),
            id: id.to_owned(),
            at_ms: 1_767_225_600_000,
            case_id: case_id.map(str::to_owned),
            spec_version: spec_version.to_owned(),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: method.to_owned(),
            },
            kind: kind.to_owned(),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
    }

    fn pinned_unpayable_store(spec: &Value) -> MemoryTrailStore {
        let mut cases_only = spec.clone();
        cases_only.as_object_mut().unwrap().remove("roster");
        let pinned = CasesSpec::from_canonical_json(&cases_only.to_string()).unwrap();
        let hash = pinned.cases_hash().as_str().to_owned();
        MemoryTrailStore::from_parts(
            vec![StoredSpecArtifact {
                cases_hash: hash.clone(),
                canonical_json: pinned.canonical_cases_json().to_owned(),
                stored_at_ms: 1_767_225_600_000,
            }],
            vec![
                stored_entry(
                    (1, "b-000001", "f-000001"),
                    (Some("c-000001"), &hash),
                    ("open", "case-opened"),
                    &json!({
                        "case_id": "c-000001",
                        "protocol": "outcome",
                        "data": { "pendingClass": "ops" },
                        "origin": { "kind": "external" }
                    }),
                ),
                stored_entry(
                    (2, "b-000002", "f-000002"),
                    (Some("c-000001"), &hash),
                    ("bind-seat", "seat-bound"),
                    &json!({
                        "seat_id": "s-000001",
                        "role": "lead",
                        "binding": { "kind": "case", "case_id": "c-000001" }
                    }),
                ),
            ],
        )
    }

    fn clone_store(store: &MemoryTrailStore) -> MemoryTrailStore {
        MemoryTrailStore::from_parts(
            store.read_spec_artifacts().unwrap(),
            store.read_all().unwrap(),
        )
    }

    fn reopen(store: &MemoryTrailStore, at_ms: i64) -> Engine<MemoryTrailStore, FixedClock> {
        Engine::open_existing(
            clone_store(store),
            FixedClock(at_ms),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_: Option<&NamespacedName>| {
                Ok(None)
            }),
        )
        .unwrap()
    }

    #[test]
    fn guild_t8_unpayable_close_despite_regression_refused_and_fixed_admitted() {
        let mut spec = base_spec();
        let errs = admit(&spec).unwrap_err();
        assert_unpayable(
            &errs,
            "protocols.outcome.steps[1].needs[1].class",
            "close-despite-regression",
            "decide-as-user",
        );

        spec["protocols"]["outcome"]["steps"][1]["needs"][0]["roles"] =
            json!(["user", "chief-of-staff"]);
        admit(&spec).unwrap();

        spec["protocols"]["outcome"]["steps"][1]["needs"][0]["roles"] =
            json!(["lead", "chief-of-staff"]);
        admit(&spec).unwrap();
    }

    #[test]
    fn from_case_field_requires_every_allowed_class_to_meet_answer_roles() {
        let mut spec = base_spec();
        spec["protocols"]["outcome"]["steps"][1]["needs"] = json!([
            {
                "kind": "answer",
                "roles": ["chief-of-staff"],
                "shape": "outcome-ans",
                "variants": ["CloseDespiteRegression"]
            },
            {
                "kind": "authorization",
                "classFromCaseField": "pendingClass",
                "allowedClasses": ["ops", "money"]
            }
        ]);

        let errs = admit(&spec).unwrap_err();
        assert_eq!(errs.len(), 1, "only money is unpayable, got {errs:?}");
        assert_unpayable(
            &errs,
            "protocols.outcome.steps[1].needs[1].allowedClasses[1]",
            "close-despite-regression",
            "money",
        );

        spec["protocols"]["outcome"]["steps"][1]["needs"][0]["roles"] =
            json!(["chief-of-staff", "user"]);
        admit(&spec).unwrap();
    }

    #[test]
    fn delegated_when_away_meets_authorization_class_at_admission() {
        let mut spec = base_spec();
        spec["classes"]["money"]["delegatedWhenAway"] =
            json!([{ "role": "chief-of-staff", "forRole": "user" }]);
        spec["protocols"]["outcome"]["steps"][1]["needs"] = json!([
            {
                "kind": "answer",
                "roles": ["chief-of-staff"],
                "shape": "outcome-ans",
                "variants": ["CloseDespiteRegression"]
            },
            {
                "kind": "authorization",
                "class": "money"
            }
        ]);
        admit(&spec).unwrap();

        spec["classes"]["money"]["delegatedWhenAway"] =
            json!([{ "role": "lead", "forRole": "user" }]);
        let errs = admit(&spec).unwrap_err();
        assert_unpayable(
            &errs,
            "protocols.outcome.steps[1].needs[1].class",
            "close-despite-regression",
            "money",
        );
    }

    #[test]
    fn pinned_trail_with_unpayable_authorization_replays_on_both_paths() {
        let spec = base_spec();
        let errs = admit(&spec).unwrap_err();
        assert_unpayable(
            &errs,
            "protocols.outcome.steps[1].needs[1].class",
            "close-despite-regression",
            "decide-as-user",
        );

        let store = pinned_unpayable_store(&spec);
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let cid = CaseId::new("c-000001").unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Open);
        assert_eq!(
            replayed.cases()[&cid].state(),
            &StateName::new("reviewing").unwrap()
        );

        let mut eng = reopen(&store, 1_767_225_601_000);
        assert_eq!(&eng.snapshots(), replayed.cases());

        let lead = SeatId::new("s-000001").unwrap();
        let payload = DataMap::from([(
            String::from("_tag"),
            parse_exact_json("\"Finish\"").unwrap(),
        )]);
        let admitted = eng
            .admit_answer(&cid, &lead, DebtSubject::State, &payload)
            .unwrap();
        eng.submit_answer(&lead, admitted).unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);

        let closed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(closed.cases()[&cid].phase(), CasePhase::Closed);
        assert_eq!(
            &reopen(eng.store(), 1_767_225_602_000).snapshots(),
            closed.cases()
        );
    }

    fn close_answer(roles: &[&str]) -> Value {
        json!({
            "kind": "answer",
            "roles": roles,
            "shape": "outcome-ans",
            "variants": ["CloseDespiteRegression"]
        })
    }

    #[test]
    fn mixed_any_with_non_answer_branch_preserves_answer_roles() {
        let mut spec = base_spec();
        spec["protocols"]["outcome"]["steps"][1]["needs"] = json!([
            close_answer(&["chief-of-staff"]),
            {
                "kind": "any",
                "of": [
                    close_answer(&["lead"]),
                    { "kind": "children", "condition": "ended", "allowEmpty": true }
                ]
            },
            { "kind": "authorization", "class": "ops" }
        ]);
        admit(&spec).unwrap();

        spec["protocols"]["outcome"]["steps"][1]["needs"][2]["class"] = json!("money");
        let errs = admit(&spec).unwrap_err();
        assert_unpayable(
            &errs,
            "protocols.outcome.steps[1].needs[2].class",
            "close-despite-regression",
            "money",
        );

        spec["protocols"]["outcome"]["steps"][1]["needs"][2]["class"] = json!("ops");
        spec["protocols"]["outcome"]["steps"][1]["needs"][1]["of"] =
            json!([close_answer(&["lead"]), close_answer(&["user"])]);
        let errs = admit(&spec).unwrap_err();
        assert_unpayable(
            &errs,
            "protocols.outcome.steps[1].needs[2].class",
            "close-despite-regression",
            "ops",
        );
    }

    #[test]
    fn mixed_any_without_outer_answer_bounds_to_declared_answer_roles() {
        let mut spec = base_spec();
        spec["protocols"]["outcome"]["steps"][1]["needs"] = json!([
            {
                "kind": "any",
                "of": [
                    close_answer(&["lead"]),
                    { "kind": "children", "condition": "ended", "allowEmpty": true }
                ]
            },
            { "kind": "authorization", "class": "money" }
        ]);
        let errs = admit(&spec).unwrap_err();
        assert_unpayable(
            &errs,
            "protocols.outcome.steps[1].needs[1].class",
            "close-despite-regression",
            "money",
        );

        spec["protocols"]["outcome"]["steps"][1]["needs"][0]["of"][0]["roles"] =
            json!(["lead", "user"]);
        admit(&spec).unwrap();
    }
}
