#[cfg(test)]
mod tests {
    use telar_core::case::{CheckOutcome, DebtSubject::State, Engine, replay_from_store};
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, ExactJson, InstallationSpec, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, MemoryTrailStore, TrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    const SPEC: &str = r#"{
      "format": "telar.spec/1",
      "name": "case-arg-value",
      "schemas": {
        "str": { "kind": "string", "nonEmpty": true },
        "empty": { "kind": "struct", "fields": {} },
        "note": { "kind": "struct", "fields": { "text": { "schema": { "kind": "ref", "schema": "str" } } } },
        "id-arg": { "kind": "struct", "fields": { "id": { "schema": { "kind": "ref", "schema": "str" } } } },
        "kid-data": { "kind": "struct", "fields": { "parent": { "schema": { "kind": "ref", "schema": "str" } } } },
        "parent-data": {
          "kind": "struct",
          "fields": {
            "origin": { "schema": { "kind": "ref", "schema": "str" }, "optional": true },
            "log": { "schema": { "kind": "array", "item": { "kind": "ref", "schema": "str" } }, "optional": true }
          }
        }
      },
      "classes": { "ops": { "authorizedRoles": ["worker"], "requires": [], "admitsImpossible": false } },
      "roles": { "worker": { "view": "all" } },
      "checks": { "world.ready": { "input": "id-arg" } },
      "actions": { "acme/action/echo/1": { "input": "id-arg", "output": "id-arg" } },
      "messages": { "ping": { "payload": "id-arg", "template": "case={{id}}", "ack": { "kind": "none" } } },
      "root": "auto",
      "protocols": {
        "kid": {
          "states": ["open", "done"],
          "start": "open",
          "final": ["done"],
          "data": "kid-data",
          "children": [],
          "steps": [
            { "name": "finish", "from": "open", "to": "done", "needs": [{ "kind": "answer", "roles": ["worker"], "shape": "note" }], "then": [] }
          ]
        },
        "auto": {
          "states": ["open", "spawned", "done"],
          "start": "open",
          "final": ["done"],
          "data": "parent-data",
          "children": ["kid"],
          "steps": [
            {
              "name": "spawn",
              "from": "open",
              "to": "spawned",
              "needs": [],
              "then": [
                { "kind": "open-child", "protocol": "kid", "forRole": "worker", "dataMap": { "parent": { "$case": "id" } } },
                { "kind": "record-data", "mode": "set", "targetField": "origin", "value": { "$case": "id" } },
                { "kind": "record-data", "mode": "append", "targetField": "log", "value": { "$case": "id" } },
                { "kind": "call-action", "action": "acme/action/echo/1", "args": { "id": { "$case": "id" } } },
                { "kind": "emit-message", "toRole": "worker", "messageKind": "ping", "payloadMap": { "id": { "$case": "id" } } }
              ]
            },
            {
              "name": "gate",
              "from": "spawned",
              "to": "done",
              "needs": [{ "kind": "check", "check": "world.ready", "args": { "id": { "$case": "id" } } }],
              "then": [{ "kind": "cancel-children", "reason": { "$case": "id" } }]
            }
          ]
        },
        "manual": {
          "states": ["open", "handed", "done"],
          "start": "open",
          "final": ["done"],
          "data": "parent-data",
          "children": ["kid"],
          "steps": [
            {
              "name": "hand-off",
              "from": "open",
              "to": "handed",
              "needs": [{ "kind": "answer", "roles": ["worker"], "shape": "note" }],
              "then": [
                { "kind": "open-child", "protocol": "kid", "forRole": "worker", "dataMap": { "parent": { "$case": "id" } } },
                { "kind": "record-data", "mode": "set", "targetField": "origin", "value": { "$case": "id" } },
                { "kind": "call-action", "action": "acme/action/echo/1", "args": { "id": { "$case": "id" } } }
              ]
            },
            {
              "name": "close",
              "from": "handed",
              "to": "done",
              "needs": [{ "kind": "answer", "roles": ["worker"], "shape": "note" }],
              "then": [{ "kind": "cancel-children", "reason": { "$case": "id" } }]
            }
          ]
        }
      },
      "roster": { "seating": {}, "bindings": { "worker": { "by": "all" } }, "caps": {}, "grants": {} }
    }"#;

    fn engine() -> Engine<MemoryTrailStore, ManualClock> {
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(SPEC)
            .unwrap()
            .admit()
            .unwrap();
        Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn dm(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(v).unwrap()))
            .collect()
    }

    fn bind_worker(eng: &mut Engine<MemoryTrailStore, ManualClock>) -> SeatId {
        eng.bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id
    }

    fn assert_replay_matches(eng: &Engine<MemoryTrailStore, ManualClock>) {
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
    }

    fn read_entries(eng: &Engine<MemoryTrailStore, ManualClock>) -> Vec<Entry> {
        eng.store()
            .read_all()
            .unwrap()
            .into_iter()
            .map(|stored| stored.check().unwrap())
            .collect()
    }

    #[test]
    fn automatic_steps_resolve_case_id_for_each_case_and_replay_agrees() {
        let mut eng = engine();
        let _seat = bind_worker(&mut eng);
        let auto = ProtocolName::new("auto").unwrap();
        let p1 = eng.open_case(&auto, DataMap::new()).unwrap().case_id;
        let p2 = eng.open_case(&auto, DataMap::new()).unwrap().case_id;
        for pid in [&p1, &p2] {
            let snap = eng.snapshot(pid).unwrap();
            assert_eq!(snap.state().as_str(), "spawned");
            assert_eq!(
                snap.data().get("origin"),
                Some(&ExactJson::String(pid.as_str().to_owned()))
            );
            assert_eq!(
                snap.data().get("log"),
                Some(&ExactJson::Array(vec![ExactJson::String(
                    pid.as_str().to_owned()
                )]))
            );
        }
        assert_auto_facts(&eng, &p1, &p2);
        let check = CheckId::new("world.ready").unwrap();
        for pid in [&p1, &p2] {
            let awaited = eng.case_awaited_checks(pid);
            assert_eq!(awaited.len(), 1);
            assert_eq!(awaited[0].args(), &dm(&[("id", &format!("\"{pid}\""))]));
            eng.observe_check(&check, awaited[0].args(), CheckOutcome::Passed, None)
                .unwrap();
            assert_eq!(eng.snapshot(pid).unwrap().state().as_str(), "done");
        }
        assert_replay_matches(&eng);
    }

    fn str_field(map: &DataMap, key: &str) -> String {
        map.get(key).and_then(ExactJson::as_str).unwrap().to_owned()
    }

    fn kid_parents(entries: &[Entry]) -> Vec<(CaseId, String)> {
        entries
            .iter()
            .filter_map(|e| {
                let Fact::CaseOpened {
                    protocol,
                    parent: Some(parent),
                    data,
                    ..
                } = e.fact()
                else {
                    return None;
                };
                (protocol.as_str() == "kid").then(|| (parent.clone(), str_field(data, "parent")))
            })
            .collect()
    }

    fn assert_auto_facts(eng: &Engine<MemoryTrailStore, ManualClock>, p1: &CaseId, p2: &CaseId) {
        let entries = read_entries(eng);
        let child_parents = kid_parents(&entries);
        let action_ids: Vec<_> = entries
            .iter()
            .filter_map(|e| {
                let Fact::ActionRequested { case_id, args, .. } = e.fact() else {
                    return None;
                };
                Some((case_id.clone(), str_field(args, "id")))
            })
            .collect();
        let message_ids: Vec<_> = entries
            .iter()
            .filter_map(|e| {
                let Fact::MessageRecorded {
                    case_id,
                    payload,
                    rendered,
                    ..
                } = e.fact()
                else {
                    return None;
                };
                Some((case_id.clone(), str_field(payload, "id"), rendered.clone()))
            })
            .collect();
        let expected_pairs = vec![
            (p1.clone(), p1.as_str().to_owned()),
            (p2.clone(), p2.as_str().to_owned()),
        ];
        assert_eq!(child_parents, expected_pairs);
        assert_eq!(action_ids, expected_pairs);
        assert_eq!(
            message_ids,
            vec![
                (p1.clone(), p1.as_str().to_owned(), format!("case={p1}")),
                (p2.clone(), p2.as_str().to_owned(), format!("case={p2}")),
            ]
        );
    }

    #[test]
    fn manual_step_resolves_case_id_in_effects_and_cancel_children() {
        let mut eng = engine();
        let worker = bind_worker(&mut eng);
        let manual = ProtocolName::new("manual").unwrap();
        let cid = eng.open_case(&manual, DataMap::new()).unwrap().case_id;
        let payload = dm(&[("text", "\"go\"")]);
        let admitted = eng.admit_answer(&cid, &worker, State, &payload).unwrap();
        eng.submit_answer(&worker, admitted).unwrap();
        let snap = eng.snapshot(&cid).unwrap();
        assert_eq!(snap.state().as_str(), "handed");
        assert_eq!(
            snap.data().get("origin"),
            Some(&ExactJson::String(cid.as_str().to_owned()))
        );
        let admitted = eng.admit_answer(&cid, &worker, State, &payload).unwrap();
        eng.submit_answer(&worker, admitted).unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().state().as_str(), "done");
        let cancelled = read_entries(&eng).into_iter().find_map(|e| {
            let Fact::CaseCancelled { reason, .. } = e.fact() else {
                return None;
            };
            Some(reason.as_str().to_owned())
        });
        assert_eq!(cancelled.as_deref(), Some(cid.as_str()));
        assert_replay_matches(&eng);
    }
}
