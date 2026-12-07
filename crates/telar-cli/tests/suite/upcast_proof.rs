#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_core::case::Engine;
    use telar_core::protocol::{
        CaseId, InstallationSpec, ProtocolName, RoleName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::SeatKey;
    use telar_core::trail::TrailStore;
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::{Scratch, scratch};
    use telar_store::sqlite::SqliteTrailStore;

    const NAME: &str = "upcast-proof";
    const UPCASTER: &str = "upcast-proof/upcaster/work/1";
    const CONFIG: &str = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"upcast-proof\", seating: { roles: { lead: { manual: true }, worker: { manual: true } } } });\n";

    fn title() -> Value {
        json!({"schema": {"kind": "string", "nonEmpty": true}})
    }

    fn spec_with(fields: &Value, upcaster: Option<&str>) -> Value {
        let mut work = json!({
            "states": ["open", "done"],
            "start": "open",
            "final": ["done"],
            "data": "data",
            "children": [],
            "steps": [{
                "name": "finish", "from": "open", "to": "done",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Done"]}],
                "then": []
            }]
        });
        if let Some(id) = upcaster {
            work["upcaster"] = json!(id);
        }
        json!({
            "format": "telar.spec/1",
            "name": NAME,
            "schemas": {
                "data": {"kind": "struct", "fields": fields},
                "choice": {"kind": "union", "tag": "_tag", "variants": {"Done": {"kind": "struct", "fields": {}}}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {"work": work},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn v1_fields() -> Value {
        json!({"title": title()})
    }

    fn owner_fields() -> Value {
        json!({"title": title(), "owner": title()})
    }

    fn installation_module(spec: &Value, upcast_body: Option<&str>, tests: &Value) -> String {
        let upcasters = upcast_body.map_or_else(String::new, |body| {
            format!(
                "const up = defineUpcaster({{ id: \"{UPCASTER}\", upcast: ({{ data, facts, from, to }}) => {{ {body} }} }});\n"
            )
        });
        let (import, list) = if upcast_body.is_some() {
            ("defineInstallation, defineUpcaster", "upcasters: [up], ")
        } else {
            ("defineInstallation", "")
        };
        format!(
            r#"import {{ {import} }} from "telar/spec";
const spec = {spec};
const tests = {tests};
{upcasters}export const demo = defineInstallation({{ name: "{NAME}", spec: () => spec, {list}test: () => tests }});
export {{ demo as "{NAME}" }};
export const {{ declare, call }} = demo;
"#
        )
    }

    struct Proof {
        _root: Scratch,
        team: PathBuf,
        xdg_config: PathBuf,
        xdg_data: PathBuf,
        xdg_state: PathBuf,
        trail: PathBuf,
    }

    impl Proof {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let team = root.join("team");
            let xdg_data = root.join("xdg-data");
            fs::create_dir_all(&team).unwrap();
            fs::create_dir_all(xdg_data.join(format!("telar/{NAME}"))).unwrap();
            Self {
                trail: xdg_data.join(format!("telar/{NAME}/trail.sqlite")),
                xdg_config: root.join("xdg-config"),
                xdg_state: root.join("xdg-state"),
                xdg_data,
                team,
                _root: root,
            }
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.team)
                .env_clear()
                .env("PATH", "")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state);
            cmd
        }

        fn install(&self, spec: &Value, upcast_body: Option<&str>) {
            let module = installation_module(spec, upcast_body, &json!([]));
            fs::write(self.team.join("installation.mjs"), module).unwrap();
            fs::write(self.team.join("telar.config.ts"), CONFIG).unwrap();
            self.telar().arg("update").assert().success();
        }

        fn check(&self) -> String {
            let out = self.telar().arg("check").assert().success();
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn host(&self) {
            self.telar().args(["host", "--once"]).assert().success();
        }

        fn status(&self) -> String {
            let out = self.telar().arg("status").assert().success();
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn replay_ok(&self) {
            self.telar().arg("replay").assert().success();
        }

        fn store(&self) -> SqliteTrailStore {
            open_store(&self.trail)
        }

        fn moved(&self) -> Vec<Value> {
            let entries = self.store().read_all().unwrap();
            let moved = entries.into_iter().filter(|e| e.kind == "case-moved");
            moved.map(|e| e.payload.to_value()).collect()
        }

        fn engine(&self) -> Engine<SqliteTrailStore, ManualClock> {
            Engine::open_existing(
                self.store(),
                ManualClock::new(TimestampMs::new(20)),
                ValidatorRegistry::new(),
                (Box::new(NoEvaluators), |_| Ok(None)),
            )
            .unwrap()
        }

        fn data_of(&self, case: &CaseId) -> Value {
            let eng = self.engine();
            let data = eng.snapshot(case).unwrap().data().clone();
            Value::Object(
                data.iter()
                    .map(|(k, v)| (k.clone(), v.to_value()))
                    .collect(),
            )
        }

        fn version_of(&self, case: &CaseId) -> String {
            let eng = self.engine();
            let snapshot = eng.snapshot(case).unwrap();
            snapshot.spec_version().to_string()
        }
    }

    fn open_store(trail: &Path) -> SqliteTrailStore {
        let parent = trail.parent().unwrap();
        let name = trail.file_name().unwrap().to_str().unwrap();
        let kind = PowerKind::Files {
            root: parent.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        SqliteTrailStore::open_granted(files.open_sqlite(name).unwrap()).unwrap()
    }

    fn admit(raw: &Value) -> InstallationSpec {
        let exact = parse_exact_json(&raw.to_string()).unwrap();
        StoredInstallationSpec::from_exact(exact).admit().unwrap()
    }

    fn seed(proof: &Proof, v1: &Value, data: &Value) -> (CaseId, String) {
        seed_raw(proof, v1, &data.to_string())
    }

    fn seed_raw(proof: &Proof, v1: &Value, data: &str) -> (CaseId, String) {
        let spec = admit(v1);
        let hash = spec.cases().cases_hash().to_string();
        let mut eng = Engine::new(
            spec,
            proof.store(),
            ManualClock::new(TimestampMs::new(10)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        for role in ["lead", "worker"] {
            eng.bind_seat(RoleName::new(role).unwrap(), SeatKey::All)
                .unwrap();
        }
        let exact = parse_exact_json(data).unwrap();
        let map: BTreeMap<_, _> = exact.as_object().unwrap().clone();
        let case = eng
            .open_case(&ProtocolName::new("work").unwrap(), map)
            .unwrap()
            .case_id;
        (case, hash)
    }

    fn assert_pinned(proof: &Proof, case: &CaseId, v1_hash: &str) {
        assert!(proof.moved().is_empty(), "{:?}", proof.moved());
        assert_eq!(proof.version_of(case), v1_hash);
        let status = proof.status();
        assert!(status.contains("pinned cases"), "{status}");
        assert!(status.contains(case.as_str()), "{status}");
        proof.replay_ok();
    }

    const ADD_OWNER: &str = "return { data: { ...data, owner: \"unassigned\" } };";

    #[test]
    fn a_case_missing_a_field_the_adopted_schema_added_moves_with_the_declared_upcast() {
        let proof = Proof::new("upcast-moves");
        let (c1, v1_hash) = seed(
            &proof,
            &spec_with(&v1_fields(), None),
            &json!({"title": "a"}),
        );
        proof.install(&spec_with(&owner_fields(), Some(UPCASTER)), Some(ADD_OWNER));
        assert!(proof.check().contains(&format!("MOVE {c1}")));
        proof.host();
        assert_ne!(proof.version_of(&c1), v1_hash);
        assert_eq!(
            proof.data_of(&c1),
            json!({"title": "a", "owner": "unassigned"})
        );
        let moved = proof.moved();
        assert_eq!(moved.len(), 1, "{moved:?}");
        assert!(moved[0].to_string().contains("unassigned"), "{moved:?}");
        assert!(!proof.status().contains("pinned cases"));
        proof.replay_ok();
    }

    #[test]
    fn the_same_case_stays_pinned_and_listed_when_the_protocol_declares_no_upcast() {
        let proof = Proof::new("upcast-absent");
        let (c1, v1_hash) = seed(
            &proof,
            &spec_with(&v1_fields(), None),
            &json!({"title": "a"}),
        );
        proof.install(&spec_with(&owner_fields(), None), None);
        assert!(proof.check().contains(&format!("PINNED {c1}")));
        proof.host();
        assert_pinned(&proof, &c1, &v1_hash);
    }

    #[test]
    fn an_upcast_whose_data_is_still_invalid_leaves_the_case_pinned() {
        let proof = Proof::new("upcast-invalid");
        let (c1, v1_hash) = seed(
            &proof,
            &spec_with(&v1_fields(), None),
            &json!({"title": "a"}),
        );
        proof.install(
            &spec_with(&owner_fields(), Some(UPCASTER)),
            Some("return { data };"),
        );
        proof.host();
        assert_pinned(&proof, &c1, &v1_hash);
        assert_eq!(proof.data_of(&c1), json!({"title": "a"}));
    }

    #[test]
    fn an_upcast_that_changes_a_field_that_already_validates_is_refused() {
        let proof = Proof::new("upcast-touched");
        let (c1, v1_hash) = seed(
            &proof,
            &spec_with(&v1_fields(), None),
            &json!({"title": "a"}),
        );
        let body = "return { data: { title: \"changed\", owner: \"unassigned\" } };";
        proof.install(&spec_with(&owner_fields(), Some(UPCASTER)), Some(body));
        proof.host();
        assert_pinned(&proof, &c1, &v1_hash);
        assert_eq!(proof.data_of(&c1), json!({"title": "a"}));
    }

    #[test]
    fn a_failing_upcaster_pins_the_case_with_its_reason() {
        let proof = Proof::new("upcast-fails");
        let (c1, v1_hash) = seed(
            &proof,
            &spec_with(&v1_fields(), None),
            &json!({"title": "a"}),
        );
        proof.install(
            &spec_with(&owner_fields(), Some(UPCASTER)),
            Some("throw new Error(\"upcast-exploded\");"),
        );
        proof.host();
        assert_pinned(&proof, &c1, &v1_hash);
        assert!(
            proof.status().contains("upcast-exploded"),
            "{}",
            proof.status()
        );
    }

    fn rationale_fields() -> Value {
        let row = json!({"kind": "struct", "fields": {"rationale": title()}});
        json!({"title": title(), "decisions": {"schema": {"kind": "array", "item": row}}})
    }

    fn decision_fields() -> Value {
        let row = json!({"kind": "struct", "fields": {"decision": title(), "why": title()}});
        json!({"title": title(), "decisions": {"schema": {"kind": "array", "item": row}}})
    }

    #[test]
    fn an_old_shape_field_is_mapped_and_every_other_field_stays_byte_equal() {
        let proof = Proof::new("upcast-shape");
        let data =
            json!({"title": "keep", "decisions": [{"rationale": "r1"}, {"rationale": "r2"}]});
        let (c1, _) = seed(&proof, &spec_with(&rationale_fields(), None), &data);
        let body = "return { data: { ...data, decisions: data.decisions.map((row) => ({ decision: \"decided\", why: row.rationale })) } };";
        proof.install(&spec_with(&decision_fields(), Some(UPCASTER)), Some(body));
        proof.host();
        let expected = json!({
            "title": "keep",
            "decisions": [{"decision": "decided", "why": "r1"}, {"decision": "decided", "why": "r2"}]
        });
        assert_eq!(proof.data_of(&c1), expected);
        assert_eq!(proof.moved().len(), 1);
        proof.replay_ok();
    }

    #[test]
    fn a_case_whose_data_already_validates_moves_without_calling_the_upcaster() {
        let proof = Proof::new("upcast-valid");
        let (c1, v1_hash) = seed(
            &proof,
            &spec_with(&v1_fields(), None),
            &json!({"title": "a"}),
        );
        let optional =
            json!({"title": title(), "note": {"schema": {"kind": "string"}, "optional": true}});
        proof.install(
            &spec_with(&optional, Some(UPCASTER)),
            Some("throw new Error(\"must not run\");"),
        );
        proof.host();
        assert_ne!(proof.version_of(&c1), v1_hash);
        assert_eq!(proof.data_of(&c1), json!({"title": "a"}));
        assert_eq!(proof.moved().len(), 1);
        proof.replay_ok();
    }

    #[test]
    fn replay_applies_the_recorded_upcast_and_never_runs_the_upcaster() {
        let proof = Proof::new("upcast-replay");
        let (c1, _) = seed(
            &proof,
            &spec_with(&v1_fields(), None),
            &json!({"title": "a"}),
        );
        let v2 = spec_with(&owner_fields(), Some(UPCASTER));
        proof.install(&v2, Some(ADD_OWNER));
        proof.host();
        assert_eq!(proof.moved().len(), 1);
        proof.install(&v2, Some("throw new Error(\"replay must not call this\");"));
        proof.replay_ok();
        assert_eq!(
            proof.data_of(&c1),
            json!({"title": "a", "owner": "unassigned"})
        );
    }

    fn score_fields(owner: bool) -> Value {
        let mut fields = json!({"title": title(), "score": {"schema": {"kind": "number"}}});
        if owner {
            fields["owner"] = title();
        }
        fields
    }

    #[test]
    fn a_number_the_upcaster_passes_through_in_another_spelling_does_not_block_the_move() {
        let proof = Proof::new("upcast-spelling");
        let v1 = spec_with(&score_fields(false), None);
        let (c1, v1_hash) = seed_raw(&proof, &v1, r#"{"title":"a","score":1e0}"#);
        proof.install(
            &spec_with(&score_fields(true), Some(UPCASTER)),
            Some(ADD_OWNER),
        );
        proof.host();
        assert_ne!(proof.version_of(&c1), v1_hash);
        let expected = json!({"title": "a", "score": 1.0, "owner": "unassigned"});
        assert_eq!(proof.data_of(&c1), expected);
        assert_eq!(proof.moved().len(), 1);
        proof.replay_ok();
    }

    #[test]
    fn an_upcast_that_changes_a_numeric_field_by_value_is_refused() {
        let proof = Proof::new("upcast-score-changed");
        let v1 = spec_with(&score_fields(false), None);
        let (c1, v1_hash) = seed_raw(&proof, &v1, r#"{"title":"a","score":1e0}"#);
        let body = "return { data: { ...data, score: 2, owner: \"unassigned\" } };";
        proof.install(&spec_with(&score_fields(true), Some(UPCASTER)), Some(body));
        proof.host();
        assert_pinned(&proof, &c1, &v1_hash);
    }

    fn adopt_scenario(id: &str, v2: &Value, expect: &Value) -> Value {
        json!({
            "format": "telar.scenario/1", "id": id, "title": id,
            "spec": spec_with(&v1_fields(), None),
            "steps": [
                {"input": {"kind": "bind-seat", "binding": "all", "role": "worker", "as": "w"}},
                {"input": {"kind": "open", "protocol": "work", "data": {"title": "a"}, "as": "c"}},
                {"input": {"kind": "adopt", "spec": v2}, "expect": expect}
            ]
        })
    }

    #[test]
    fn a_scenario_proves_a_case_moves_only_with_its_upcast() {
        let proof = Proof::new("upcast-scenario");
        let v2_with = spec_with(&owner_fields(), Some(UPCASTER));
        let v2_without = spec_with(&owner_fields(), None);
        let moves = adopt_scenario(
            "upcast/moves",
            &v2_with,
            &json!({
                "data": {"$c": {"title": "a", "owner": "unassigned"}},
                "trail": {"scope": "step", "contains": [{"kind": "case-moved"}]}
            }),
        );
        let pinned = adopt_scenario(
            "upcast/pinned",
            &v2_without,
            &json!({"trail": {"scope": "step", "absent": [{"kind": "case-moved"}]}}),
        );
        let tests = json!([{"scenario": moves}, {"scenario": pinned}]);
        let module = installation_module(&v2_with, Some(ADD_OWNER), &tests);
        fs::write(proof.team.join("installation.mjs"), module).unwrap();
        fs::write(proof.team.join("telar.config.ts"), CONFIG).unwrap();
        proof.telar().arg("update").assert().success();
        let out = proof.telar().arg("test").assert().success();
        let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        assert!(stdout.contains("PASSED test 0 (upcast/moves"), "{stdout}");
        assert!(stdout.contains("PASSED test 1 (upcast/pinned"), "{stdout}");
    }
}
