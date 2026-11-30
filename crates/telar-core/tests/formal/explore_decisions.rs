#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{StoredEntry, StoredSpecArtifact, TrailStore};
    use telar_core::world::TimestampMs;

    use std::collections::BTreeSet;
    use telar_core::case::{Engine, replay_from_store_with};
    use telar_core::protocol::{
        DataMap, EvaluatorId, ExactJson, InstallationSpec, ProtocolName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::world::{CheckEvaluator, Evaluation, EvaluatorError, ManualClock};

    const FRAME: &str = r#"{"format":"telar.spec/1","name":"decisions","governedBy":"ops","schemas":{"d":{"kind":"struct","fields":{"x":{"schema":{"kind":"number"}}}},"cmp":{"kind":"struct","fields":{"left":{"schema":{"kind":"number"}},"right":{"schema":{"kind":"number"}}}},"tag":{"kind":"struct","fields":{"tag":{"schema":{"kind":"string","nonEmpty":true}}}},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{"std.eq":{"input":"cmp","evaluator":"telar.std/compare/1"},"guild.vote":{"input":"tag","evaluator":"guild.vote"},"guild.alias":{"input":"tag","evaluator":"guild.vote"}},"actions":{},"messages":{},"root":"p","protocols":{PROTOCOLS},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    const EXCLUSIVE: &str = r#""p":{"states":["start","deciding","judged","right","done"],"start":"start","final":["right","done"],"data":"d","openData":"d","children":[],"steps":[
        {"name":"enter","from":"start","to":"deciding","needs":[],"then":[]},
        {"name":"enter-too","from":"start","to":"deciding","needs":[],"then":[]},
        {"name":"left","from":"deciding","to":"judged","needs":[{"kind":"check","check":"std.eq","args":{"left":{"$literal":1},"right":{"$literal":1}}}],"then":[]},
        {"name":"right","from":"deciding","to":"right","needs":[{"kind":"check","check":"std.eq","args":{"left":{"$field":"x"},"right":{"$literal":2}}}],"then":[]},
        {"name":"vote","from":"judged","to":"done","needs":[{"kind":"any","of":[{"kind":"check","check":"guild.vote","args":{"tag":{"$literal":"a"}}},{"kind":"check","check":"guild.alias","args":{"tag":{"$literal":"a"}}}]}],"then":[]}]}"#;

    const BLOCKED: &str = r#""p":{"states":["start","waiting","done"],"start":"start","final":["done"],"data":"d","openData":"d","children":["kid"],"steps":[
        {"name":"spawn","from":"start","to":"waiting","needs":[],"then":[{"kind":"open-child","protocol":"kid","forRole":"lead","dataMap":{"text":{"$literal":"n"}}}]},
        {"name":"finish","from":"waiting","to":"done","needs":[{"kind":"check","check":"std.eq","args":{"left":{"$field":"x"},"right":{"$literal":1}}}],"then":[]}]},
        "kid":{"states":["open","done"],"start":"open","final":["done"],"data":"ans","openData":"ans","children":[],"steps":[
        {"name":"finish","from":"open","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"ans"}],"then":[]}]}"#;

    const XS: [&str; 3] = ["0", "1", "2"];
    const REACHED: &[&str] = &[
        "accepted as written",
        "accepted altered open",
        "refused altered open",
        "refused flipped plugin answer",
        "refused dropped check",
        "refused swapped step",
    ];

    #[derive(Debug)]
    struct Judge(Option<bool>);

    impl CheckEvaluator for Judge {
        fn evaluate(
            &mut self,
            id: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            let side = |k: &str| args.get(k).map(ExactJson::to_json_string);
            let holds = match (id, self.0) {
                (EvaluatorId::Std(_), _) => side("left") == side("right"),
                (EvaluatorId::Plugin(_), Some(answer)) => answer,
                (EvaluatorId::Plugin(_), None) => {
                    return Err(EvaluatorError {
                        evaluator: id.clone(),
                        reason: String::from("replay asked a plugin"),
                    });
                }
            };
            Ok(if holds {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    struct Run {
        artifacts: Vec<StoredSpecArtifact>,
        trail: Vec<StoredEntry>,
    }

    type Trail = Vec<StoredEntry>;
    type Forgery = (&'static str, Trail);
    type Step = (String, String, String);
    type Written = Vec<(String, String)>;

    fn live(protocols: &str, x: &str, judge: Judge) -> Option<Run> {
        let json = FRAME.replace("PROTOCOLS", protocols);
        let spec: InstallationSpec = StoredInstallationSpec::from_json_str(&json)
            .unwrap()
            .admit()
            .unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let validators = ValidatorRegistry::new();
        let store = MemoryTrailStore::default();
        let mut eng = Engine::new(spec, store, clock, validators, (Box::new(judge), None)).unwrap();
        let data: DataMap = [("x".to_owned(), parse_exact_json(x).unwrap())].into();
        eng.open_case(&ProtocolName::new("p").unwrap(), data).ok()?;
        Some(Run {
            artifacts: eng.store().read_spec_artifacts().unwrap(),
            trail: eng.store().read_all().unwrap(),
        })
    }

    fn written(trail: &[StoredEntry]) -> Written {
        trail
            .iter()
            .map(|e| (e.kind.clone(), e.payload.to_json_string()))
            .collect()
    }

    fn edited(trail: &[StoredEntry], at: usize, field: &str, value: ExactJson) -> Trail {
        let mut out = trail.to_vec();
        if let ExactJson::Object(map) = &mut out[at].payload {
            map.insert(field.to_owned(), value);
        }
        out
    }

    fn steps_of(protocols: &str) -> Vec<Step> {
        let json = FRAME.replace("PROTOCOLS", protocols);
        let spec = parse_exact_json(&json).unwrap();
        let p = &spec.get("protocols").unwrap().get("p").unwrap();
        let text =
            |s: &ExactJson, k: &str| s.get(k).and_then(ExactJson::as_str).unwrap().to_owned();
        p.get("steps")
            .and_then(ExactJson::as_array)
            .unwrap()
            .iter()
            .map(|s| (text(s, "name"), text(s, "from"), text(s, "to")))
            .collect()
    }

    fn other_open_values(trail: &[StoredEntry], at: usize) -> Vec<Forgery> {
        let Some(ExactJson::Object(data)) = trail[at].payload.get("data") else {
            return Vec::new();
        };
        let Some(now) = data.get("x").map(ExactJson::to_json_string) else {
            return Vec::new();
        };
        let with = |x: &str| {
            let mut data = data.clone();
            data.insert("x".to_owned(), parse_exact_json(x).unwrap());
            (
                "altered open",
                edited(trail, at, "data", ExactJson::Object(data)),
            )
        };
        XS.iter().filter(|x| **x != now).map(|x| with(x)).collect()
    }

    fn other_checks(trail: &[StoredEntry], at: usize) -> Vec<Forgery> {
        let mut dropped = trail.to_vec();
        dropped.remove(at);
        let mut out = vec![("dropped check", dropped)];
        let payload = &trail[at].payload;
        let plugin = payload.to_json_string().contains("guild.vote");
        if let (true, Some(ExactJson::Bool(ok))) = (plugin, payload.get("ok")) {
            let flipped = edited(trail, at, "ok", ExactJson::Bool(!ok));
            out.push(("flipped plugin answer", flipped));
        }
        out
    }

    fn other_steps(trail: &[StoredEntry], at: usize, steps: &[Step]) -> Vec<Forgery> {
        let name = trail[at].payload.get("step").and_then(ExactJson::as_str);
        let Some((_, from, to)) = steps.iter().find(|s| Some(s.0.as_str()) == name) else {
            return Vec::new();
        };
        steps
            .iter()
            .filter(|s| &s.1 == from && &s.2 == to && Some(s.0.as_str()) != name)
            .map(|s| {
                let forged = edited(trail, at, "step", ExactJson::String(s.0.clone()));
                ("swapped step", forged)
            })
            .collect()
    }

    fn forgeries(trail: &[StoredEntry], protocols: &str) -> Vec<Forgery> {
        let steps = steps_of(protocols);
        let mut out = vec![("as written", trail.to_vec())];
        for (at, entry) in trail.iter().enumerate() {
            out.extend(match entry.kind.as_str() {
                "case-opened" => other_open_values(trail, at),
                "check-observed" => other_checks(trail, at),
                "step-taken" => other_steps(trail, at, &steps),
                _ => Vec::new(),
            });
        }
        out
    }

    fn verdict(run: &Run, (label, forged): &Forgery, writes: &BTreeSet<Written>) -> String {
        let forged_store = MemoryTrailStore::from_parts(run.artifacts.clone(), forged.clone());
        let validators = ValidatorRegistry::new();
        let outcome = replay_from_store_with(&forged_store, &validators, &mut Judge(None));
        let story = format!(
            "{label}\n  from {:?}\n  to   {:?}",
            written(&run.trail),
            written(forged)
        );
        match (outcome, writes.contains(&written(forged))) {
            (Ok(_), false) => panic!("replay accepted a trail live never writes: {story}"),
            (Err(err), true) => panic!("replay refused a trail live writes: {err}: {story}"),
            (Ok(_), true) => format!("accepted {label}"),
            (Err(_), false) => format!("refused {label}"),
        }
    }

    fn check_spec(protocols: &str, seen: &mut BTreeSet<String>) {
        let runs: Vec<Run> = XS
            .iter()
            .flat_map(|x| [false, true].map(|p| live(protocols, x, Judge(Some(p)))))
            .flatten()
            .collect();
        let writes: BTreeSet<_> = runs.iter().map(|r| written(&r.trail)).collect();
        assert!(!writes.is_empty(), "live wrote no trail");
        for run in &runs {
            for forgery in forgeries(&run.trail, protocols) {
                seen.insert(verdict(run, &forgery, &writes));
            }
        }
    }

    #[test]
    fn replay_accepts_exactly_the_trails_live_writes() {
        let mut seen = BTreeSet::new();
        for protocols in [EXCLUSIVE, BLOCKED] {
            check_spec(protocols, &mut seen);
        }
        for label in REACHED {
            assert!(seen.contains(*label), "never reached: {label}");
        }
    }
}
