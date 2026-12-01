#[cfg(test)]
mod tests {
    use telar_core::case::{CaseDoc, Engine, OpenCaseRequest, SeatDoc, SeatFilter};
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, FieldName, NonEmptyString, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{Principal, SeatHolder, SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"read-scope","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"d":{"kind":"struct","fields":{}},"out":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"lineage"},"builder":{"view":"lineage"},"reviewer":{"view":"lineage"}},"checks":{},"actions":{},"messages":{},"root":"area","protocols":{"area":{"states":["open","done"],"start":"open","final":["done"],"data":"out","children":["outcome"],"steps":[{"name":"end","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"ans"}],"then":[]}]},"outcome":{"states":["open","done"],"start":"open","final":["done"],"data":"out","children":["reading"],"steps":[{"name":"end","from":"open","to":"done","needs":[{"kind":"answer","roles":["builder"],"shape":"ans"}],"then":[]}]},"reading":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"roleViews":{"reviewer":{"view":"blind"}},"steps":[{"name":"end","from":"open","to":"done","needs":[{"kind":"answer","roles":["reviewer"],"shape":"ans"}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{},"bindings":{"lead":{"by":"field","field":"project"}}}}"#;

    const NOTHING: [&str; 0] = [];

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    struct World {
        eng: Eng,
        c1: CaseId,
        c2: CaseId,
        c3: CaseId,
        c4: CaseId,
        c5: CaseId,
        lead: SeatId,
        builder: SeatId,
        reviewer: SeatId,
    }

    fn open(
        eng: &mut Eng,
        protocol: &str,
        parent: Option<&CaseId>,
        project: Option<&str>,
    ) -> CaseId {
        let data = project.map_or_default(|p| {
            DataMap::from([(String::from("project"), ExactJson::String(p.to_owned()))])
        });
        let req = OpenCaseRequest {
            protocol: ProtocolName::new(protocol).unwrap(),
            parent: parent.cloned(),
            for_role: None,
            scope: None,
            data,
        };
        eng.open_case_with(req).unwrap().case_id
    }

    fn seat(eng: &mut Eng, role: &str, key: SeatKey) -> SeatId {
        let role = RoleName::new(role).unwrap();
        eng.bind_seat(role, key).unwrap().seat_id
    }

    fn world() -> World {
        let spec = StoredInstallationSpec::from_json_str(SPEC).unwrap();
        let mut eng = Engine::new(
            spec.admit().unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let c1 = open(&mut eng, "area", None, Some("alpha"));
        let c2 = open(&mut eng, "outcome", Some(&c1), Some("alpha"));
        let c3 = open(&mut eng, "reading", Some(&c2), None);
        let c4 = open(&mut eng, "area", None, Some("beta"));
        let c5 = open(&mut eng, "outcome", Some(&c4), Some("beta"));
        let project = SeatKey::Field {
            field: FieldName::new("project").unwrap(),
            value: NonEmptyString::new("alpha").unwrap(),
        };
        let lead = seat(&mut eng, "lead", project);
        let builder = seat(
            &mut eng,
            "builder",
            SeatKey::Case {
                case_id: c2.clone(),
            },
        );
        let reviewer = seat(
            &mut eng,
            "reviewer",
            SeatKey::Case {
                case_id: c3.clone(),
            },
        );
        let held = SeatHolder::from([(
            NonEmptyString::new("thread").unwrap(),
            NonEmptyString::new("th-lead").unwrap(),
        )]);
        eng.hold_seat(&lead, held, None).unwrap();
        World {
            eng,
            c1,
            c2,
            c3,
            c4,
            c5,
            lead,
            builder,
            reviewer,
        }
    }

    fn case_ids(docs: &[CaseDoc]) -> Vec<&str> {
        docs.iter().map(|d| d.id.as_str()).collect()
    }

    fn seat_ids(docs: &[SeatDoc]) -> Vec<&str> {
        docs.iter().map(|d| d.id.as_str()).collect()
    }

    fn visible(w: &World, principal: &Principal) -> Vec<CaseId> {
        w.eng
            .read_scope(principal)
            .visible()
            .iter()
            .cloned()
            .collect()
    }

    fn filter(role: Option<&str>, eligible_for: Option<&CaseId>) -> SeatFilter {
        SeatFilter {
            role: role.map(|r| RoleName::new(r).unwrap()),
            eligible_for: eligible_for.cloned(),
        }
    }

    #[test]
    fn a_seat_reads_its_lineage_view() {
        let w = world();
        let scope = w.eng.read_scope(&Principal::Seat(w.builder.clone()));
        assert_eq!(
            visible(&w, &Principal::Seat(w.builder.clone())),
            [w.c1.clone(), w.c2.clone(), w.c3.clone()]
        );
        assert_eq!(
            case_ids(&scope.lineage(&w.c2)),
            [w.c2.as_str(), w.c1.as_str()]
        );
        let doc = scope.case(&w.c2).unwrap();
        assert_eq!(doc.protocol.as_str(), "outcome");
        assert_eq!(doc.parent.as_ref(), Some(&w.c1));
        assert_eq!(doc.state.as_str(), "open");
        assert_eq!(
            doc.data.get("project"),
            Some(&ExactJson::String(String::from("alpha")))
        );
    }

    #[test]
    fn a_blind_seat_reads_its_case_and_parent_only() {
        let w = world();
        let scope = w.eng.read_scope(&Principal::Seat(w.reviewer.clone()));
        assert_eq!(
            visible(&w, &Principal::Seat(w.reviewer.clone())),
            [w.c2.clone(), w.c3.clone()]
        );
        assert!(scope.case(&w.c1).is_none());
        assert_eq!(
            case_ids(&scope.lineage(&w.c3)),
            [w.c3.as_str(), w.c2.as_str()]
        );
    }

    #[test]
    fn a_case_reads_what_a_lineage_seat_on_it_would() {
        let w = world();
        let as_case = |c: &CaseId| visible(&w, &Principal::Case(c.clone()));
        assert_eq!(
            as_case(&w.c2),
            visible(&w, &Principal::Seat(w.builder.clone()))
        );
        assert_eq!(as_case(&w.c2), [w.c1.clone(), w.c2.clone(), w.c3.clone()]);
        assert_eq!(as_case(&w.c3), [w.c1.clone(), w.c2.clone(), w.c3.clone()]);
        assert_eq!(as_case(&w.c5), [w.c4.clone(), w.c5.clone()]);
        assert_eq!(as_case(&CaseId::new("c-missing").unwrap()), []);
        let scope = w.eng.read_scope(&Principal::Case(w.c5.clone()));
        assert!(scope.case(&w.c2).is_none());
        assert_eq!(
            seat_ids(&scope.seats(&filter(None, None))),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn the_host_reads_every_case_and_every_active_seat() {
        let mut w = world();
        let beta = SeatKey::Field {
            field: FieldName::new("project").unwrap(),
            value: NonEmptyString::new("beta").unwrap(),
        };
        let gone = seat(&mut w.eng, "lead", beta);
        w.eng.close_seat(&gone).unwrap();
        let all = [&w.c1, &w.c2, &w.c3, &w.c4, &w.c5].map(Clone::clone);
        assert_eq!(visible(&w, &Principal::Installation), all);
        let scope = w.eng.read_scope(&Principal::Installation);
        assert_eq!(scope.case(&w.c5).unwrap().parent.as_ref(), Some(&w.c4));
        let seats = scope.seats(&filter(None, None));
        let expected = [&w.lead, &w.builder, &w.reviewer].map(SeatId::as_str);
        assert_eq!(seat_ids(&seats), expected);
    }

    #[test]
    fn out_of_view_reads_as_absent() {
        let w = world();
        let scope = w.eng.read_scope(&Principal::Seat(w.builder.clone()));
        let unknown = CaseId::new("c-missing").unwrap();
        assert!(scope.case(&w.c5).is_none() && scope.case(&unknown).is_none());
        assert_eq!(case_ids(&scope.lineage(&w.c5)), NOTHING);
        assert_eq!(case_ids(&scope.lineage(&unknown)), NOTHING);
        assert_eq!(seat_ids(&scope.seats(&filter(None, Some(&w.c5)))), NOTHING);
        let stranger = Principal::Seat(SeatId::new("s-missing").unwrap());
        assert_eq!(visible(&w, &stranger), []);
        let seats = w.eng.read_scope(&stranger).seats(&filter(None, None));
        assert_eq!(seat_ids(&seats), NOTHING);
    }

    #[test]
    fn lineage_stops_at_the_first_case_out_of_view() {
        let w = world();
        let scope = w.eng.read_scope(&Principal::Seat(w.reviewer.clone()));
        let chain = scope.lineage(&w.c3);
        assert_eq!(case_ids(&chain), [w.c3.as_str(), w.c2.as_str()]);
        assert_eq!(chain.last().unwrap().parent.as_ref(), Some(&w.c1));
        assert!(scope.case(&w.c1).is_none());
    }

    #[test]
    fn seats_are_filtered_by_role_and_eligible_for() {
        let w = world();
        let host = w.eng.read_scope(&Principal::Installation);
        let leads = host.seats(&filter(Some("lead"), Some(&w.c2)));
        assert_eq!(seat_ids(&leads), [w.lead.as_str()]);
        let thread = NonEmptyString::new("thread").unwrap();
        assert_eq!(
            leads[0].holder.get(&thread).map(NonEmptyString::as_str),
            Some("th-lead")
        );
        let on_c2 = host.seats(&filter(None, Some(&w.c2)));
        assert_eq!(seat_ids(&on_c2), [w.lead.as_str(), w.builder.as_str()]);
        let reviewers = host.seats(&filter(Some("reviewer"), Some(&w.c2)));
        assert_eq!(seat_ids(&reviewers), NOTHING);
        let leads_on_c5 = host.seats(&filter(Some("lead"), Some(&w.c5)));
        assert_eq!(seat_ids(&leads_on_c5), NOTHING);
        let builders = host.seats(&filter(Some("builder"), None));
        assert_eq!(seat_ids(&builders), [w.builder.as_str()]);
        let as_builder = w.eng.read_scope(&Principal::Seat(w.builder.clone()));
        assert_eq!(
            seat_ids(&as_builder.seats(&filter(None, None))),
            [w.lead.as_str(), w.builder.as_str(), w.reviewer.as_str()]
        );
    }
}
