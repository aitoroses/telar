#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};
    use telar_core::case::{DebtSubject::State, Engine, replay_from_store};
    use telar_core::protocol::{
        DataMap, ExactJson, FieldName, NonEmptyString, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::{MemoryTrailStore, TrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"replay-growth","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"d":{"kind":"struct","fields":{"area":{"schema":{"kind":"ref","schema":"str"}}}},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"},"reader":{"view":"lineage"}},"checks":{},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"finish","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"ans"}],"then":[]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"},"reader":{"by":"field","field":"area"}},"caps":{},"grants":{}}}"#;

    const SMALL: usize = 300;
    const LARGE: usize = SMALL * 4;
    const MAX_GROWTH: u32 = 8;

    fn text(field: &str, value: &str) -> DataMap {
        DataMap::from([(field.to_owned(), ExactJson::String(value.to_owned()))])
    }

    fn trail(cases: usize) -> MemoryTrailStore {
        let spec = StoredInstallationSpec::from_json_str(SPEC).unwrap();
        let mut eng = Engine::new(
            spec.admit().unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let area = SeatKey::Field {
            field: FieldName::new("area").unwrap(),
            value: NonEmptyString::new("x").unwrap(),
        };
        eng.bind_seat(RoleName::new("reader").unwrap(), area)
            .unwrap();
        let p = ProtocolName::new("p").unwrap();
        for i in 0..cases {
            let case = eng.open_case(&p, text("area", "x")).unwrap().case_id;
            if i % 2 == 0 {
                let admitted = eng
                    .admit_answer(&case, &lead, State, &text("text", "ok"))
                    .unwrap();
                eng.submit_answer(&lead, admitted).unwrap();
            }
        }
        MemoryTrailStore::from_parts(
            eng.store().read_spec_artifacts().unwrap(),
            eng.store().read_all().unwrap(),
        )
    }

    fn replay_time(store: &MemoryTrailStore, cases: usize) -> Duration {
        let start = Instant::now();
        let world = replay_from_store(store, &ValidatorRegistry::new()).unwrap();
        let took = start.elapsed();
        assert_eq!(world.cases().len(), cases);
        let sees_all = |seat| world.seat_view(seat).map(|v| v.visible_cases().len());
        assert!(
            world
                .seats()
                .keys()
                .all(|seat| sees_all(seat) == Some(cases))
        );
        took
    }

    #[test]
    fn replay_grows_linearly_with_cases() {
        let (small, large) = (trail(SMALL), trail(LARGE));
        let (mut fast_small, mut fast_large) = (Duration::MAX, Duration::MAX);
        for _ in 0..9 {
            fast_small = fast_small.min(replay_time(&small, SMALL));
            fast_large = fast_large.min(replay_time(&large, LARGE));
        }
        assert!(
            fast_large < fast_small * MAX_GROWTH,
            "4x the cases took {fast_large:?} against {fast_small:?}, over {MAX_GROWTH}x"
        );
    }
}
