#[cfg(test)]
mod tests {
    include!("common/mod.rs");
    use telar_core::trail::{Entry, StoredEntry, StoredSpecArtifact, TrailStore};
    use telar_core::world::TimestampMs;
    include!("common/fixture.rs");

    use serde_json::{Value, json};
    use telar_core::case::{
        DebtSubject::State, Engine, EngineError, OpenCaseRequest, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, FieldName, NonEmptyString, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    const PRE_W68: &str = include_str!("fixtures/pre-w68-scope-seat-trail.json");
    const GUILD_LIKE: &str = include_str!("fixtures/guild-like.spec.json");

    fn bound_engine() -> Eng {
        let mut spec: Value = serde_json::from_str(GUILD_LIKE).unwrap();
        spec["roster"]["bindings"] = json!({"cos": {"by": "all"},
            "lead": {"by": "field", "field": "project"}, "owner": {"by": "ancestor", "protocol": "conv"}});
        let spec = StoredInstallationSpec::from_json_str(&spec.to_string()).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), None);
        let validators = ValidatorRegistry::new();
        Engine::new(
            spec.admit().unwrap(),
            MemoryTrailStore::default(),
            clock,
            validators,
            plugins,
        )
        .unwrap()
    }

    fn data(key: &str, value: &str) -> DataMap {
        DataMap::from([(key.to_owned(), ExactJson::String(value.to_owned()))])
    }

    fn reopen(store: MemoryTrailStore) -> Eng {
        let clock = ManualClock::new(TimestampMs::new(200));
        let none = |_: Option<&_>| Ok(None);
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), none);
        Engine::open_existing(store, clock, ValidatorRegistry::new(), plugins).unwrap()
    }

    fn scope_key(value: &str) -> SeatKey {
        SeatKey::Field {
            field: FieldName::new("scope").unwrap(),
            value: NonEmptyString::new(value).unwrap(),
        }
    }

    fn answer(eng: &mut Eng, case: &CaseId, seat: &SeatId) -> Result<Vec<Entry>, EngineError> {
        let text = DataMap::from([(String::from("text"), ExactJson::String(String::from("ok")))]);
        eng.admit_answer(case, seat, State, &text)
            .and_then(|admitted| eng.submit_answer(seat, admitted))
    }

    fn owes_on(eng: &Eng, seat: &SeatId, case: &CaseId) -> bool {
        eng.seat_debts(seat).iter().any(|d| d.case_id() == case)
    }

    #[test]
    fn a_pre_w68_scope_seat_reads_as_the_scope_field() {
        replay_from_store(&fixture_store(PRE_W68), &ValidatorRegistry::new()).unwrap();
        let mut eng = reopen(fixture_store(PRE_W68));
        let lead = SeatId::new("s-000001").unwrap();
        let (alpha, beta) = (
            CaseId::new("c-000001").unwrap(),
            CaseId::new("c-000002").unwrap(),
        );
        assert_eq!(eng.seats()[&lead].binding(), &scope_key("alpha"));
        assert!(owes_on(&eng, &lead, &alpha));
        assert!(!owes_on(&eng, &lead, &beta));
        let refused = answer(&mut eng, &beta, &lead).unwrap_err();
        assert_eq!(refused.code(), "SEAT_NOT_ELIGIBLE");

        let role = RoleName::new("lead").unwrap();
        let on_beta = SeatKey::Case {
            case_id: beta.clone(),
        };
        let beta_lead = eng.bind_seat(role, on_beta).unwrap().seat_id;
        assert!(owes_on(&eng, &beta_lead, &beta));
        answer(&mut eng, &alpha, &lead).unwrap();
        answer(&mut eng, &beta, &beta_lead).unwrap();

        let written = eng.store().read_all().unwrap();
        let kinds: Vec<_> = written
            .iter()
            .filter(|e| e.kind == "seat-bound")
            .filter_map(|e| e.payload.get("binding").map(ExactJson::to_json_string))
            .collect();
        assert_eq!(
            kinds,
            [
                r#"{"kind":"scope","scope":"alpha"}"#,
                r#"{"case_id":"c-000002","kind":"case"}"#,
            ]
        );
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
    }

    #[test]
    fn a_role_binding_resolves_each_case_to_its_key() {
        let mut eng = bound_engine();
        let conv = eng.open_case(&ProtocolName::new("conv").unwrap(), data("area", "alpha"));
        let conv = conv.unwrap().case_id;
        let outcome = eng.open_case_with(OpenCaseRequest {
            protocol: ProtocolName::new("outcome").unwrap(),
            parent: Some(conv.clone()),
            for_role: None,
            scope: None,
            data: data("project", "beta"),
        });
        let outcome = outcome.unwrap().case_id;
        let key = |role: &str, case: &CaseId| eng.seat_key_for(&RoleName::new(role).unwrap(), case);
        let beta = SeatKey::Field {
            field: FieldName::new("project").unwrap(),
            value: NonEmptyString::new("beta").unwrap(),
        };
        let under = SeatKey::Ancestor {
            protocol: ProtocolName::new("conv").unwrap(),
            case_id: conv.clone(),
        };
        assert_eq!(key("lead", &outcome), Ok(beta));
        let unresolved = key("lead", &conv).unwrap_err().to_refusal();
        assert_eq!(unresolved.code(), "SEAT_KEY_UNRESOLVED");
        assert_eq!(unresolved.fix(), "the case needs field project");
        assert_eq!(key("owner", &outcome), Ok(under.clone()));
        assert_eq!(key("owner", &conv), Ok(under));
        assert_eq!(key("cos", &conv), Ok(SeatKey::All));
    }
}
