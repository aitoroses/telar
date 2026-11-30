#[cfg(test)]
mod tests {
    include!("common/mod.rs");
    use telar_core::trail::{Entry, StoredEntry, StoredSpecArtifact, TrailStore};
    use telar_core::world::TimestampMs;
    include!("common/fixture.rs");

    use telar_core::case::{DebtSubject::State, Engine, EngineError, replay_from_store};
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, FieldName, NonEmptyString, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    const PRE_W68: &str = include_str!("fixtures/pre-w68-scope-seat-trail.json");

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
        let beta_lead = eng.bind_seat(role, scope_key("beta")).unwrap().seat_id;
        assert!(owes_on(&eng, &beta_lead, &beta));
        answer(&mut eng, &alpha, &lead).unwrap();
        answer(&mut eng, &beta, &beta_lead).unwrap();

        let written = eng.store().read_all().unwrap();
        let kinds: Vec<_> = written
            .iter()
            .filter(|e| e.kind == "seat-bound")
            .map(|e| match &e.payload {
                ExactJson::Object(p) => p["binding"].to_json_string(),
                _ => String::new(),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                r#"{"kind":"scope","scope":"alpha"}"#,
                r#"{"field":"scope","kind":"field","value":"beta"}"#,
            ]
        );
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
    }
}
