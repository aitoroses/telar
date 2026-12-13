#[cfg(test)]
mod tests {
    use telar_core::seat::SeatId;
    use telar_core::trail::{Fact, StoreError};
    use telar_store::sqlite::SqliteTrailStore;

    fn seat_work_ids(store: &SqliteTrailStore, seat: &str) -> Vec<(u64, String)> {
        let entries = store.read_seat_work(&SeatId::new(seat).unwrap()).unwrap();
        entries
            .iter()
            .filter_map(|e| {
                let Fact::WorkRecorded { work, .. } = e.fact() else {
                    return None;
                };
                Some((e.seq().unwrap().as_u64(), work.id.to_string()))
            })
            .collect()
    }

    #[test]
    fn seat_work_is_one_seats_checked_work_in_seq_order() {
        let store = SqliteTrailStore::open_in_memory().unwrap();
        let db = store.handle();
        let hash = "a".repeat(64);
        db.execute(
            "INSERT INTO spec_artifacts VALUES (?1, '{}', 0)",
            &[&hash.as_str()],
        )
        .unwrap();
        let work = |seat: &str, id: &str| {
            format!(r#"{{"seat_id":"{seat}","work_id":"{id}","started_at":"t0","ended_at":"t1"}}"#)
        };
        let rows = [
            ("work-recorded", work("s-000001", "sess-a:turn-1")),
            ("work-recorded", work("s-000002", "sess-b:turn-1")),
            ("clock-advanced", String::from(r#"{"seat_id":"s-000001"}"#)),
            ("work-recorded", work("s-000001", "other:turn-2")),
        ];
        let insert = |n: usize, kind: &str, payload: &str| {
            let id = format!("f-{n:06}");
            db.execute(
                "INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version, source, ref, method, payload) VALUES ('b-000001', ?1, 7, ?2, NULL, ?3, 'host', NULL, 'record-work', ?4)",
                &[&id.as_str(), &kind, &hash.as_str(), &payload],
            )
            .unwrap();
        };
        for (n, (kind, payload)) in rows.iter().enumerate() {
            insert(n + 1, kind, payload);
        }
        assert_eq!(
            seat_work_ids(&store, "s-000001"),
            [
                (1, String::from("sess-a:turn-1")),
                (4, String::from("other:turn-2"))
            ]
        );
        assert_eq!(
            seat_work_ids(&store, "s-000002"),
            [(2, String::from("sess-b:turn-1"))]
        );
        assert_eq!(
            seat_work_ids(&store, "s-000009"),
            Vec::<(u64, String)>::new()
        );

        insert(5, "work-recorded", r#"{"seat_id":"s-000001","work_id":""}"#);
        let err = store.read_seat_work(&SeatId::new("s-000001").unwrap());
        assert!(matches!(err, Err(StoreError::Constraint { .. })), "{err:?}");
        assert_eq!(seat_work_ids(&store, "s-000002").len(), 1);
    }
}
