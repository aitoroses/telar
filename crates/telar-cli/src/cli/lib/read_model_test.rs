#[cfg(test)]
mod tests {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::config_update::cmd_update;
    use super::super::home::{CliEnv, ENGINE_CHECKPOINT, InstallationHome, Terminal};
    use super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
    use super::super::query::open_readonly_store;
    use super::super::read_model::{
        Now, Viewed, open_view_for_home, select_with_read_model_for_home,
    };
    use serde_json::{Map, json};
    use std::fs;
    use std::path::Path;
    use telar_core::seat::{Principal, SeatId};
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;

    fn test_env(root: &Path) -> CliEnv {
        CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        }
    }

    fn setup_home(tag: &str) -> (telar_scratch::Scratch, InstallationHome) {
        let root = scratch(tag).unwrap();
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let spec = json!({
            "format": "telar.spec/1",
            "name": "ckpt-rm",
            "schemas": {"empty": {"kind": "struct", "fields": {}}},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "empty", "children": [],
                    "steps": [{"name": "finish", "from": "open", "to": "done",
                        "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        let module = format!(
            "export const declare = {{ type: \"declare\", v: 1, name: \"ckpt-rm\", capabilities: [], opens: [], fills: [], wraps: [] }};\nexport const demo = {{ config: (c) => c }};\nexport {{ demo as \"ckpt-rm\" }};\nexport function call(frame) {{\n  if (frame.point === \"install:admit\" || frame.point === \"install:pack\") return {{ type: \"answer\", id: frame.id, value: [] }};\n  if (frame.point === \"install:spec\") return {{ type: \"answer\", id: frame.id, value: {spec} }};\n  return {{ type: \"error\", id: frame.id, code: \"UNKNOWN\", message: frame.point }};\n}}\n"
        );
        let cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"ckpt-rm\", initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }], seating: { roles: { lead: { manual: true } } } });\n";
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        fs::write(team.join("installation.mjs"), module).unwrap();
        let env = test_env(&root);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("ckpt-rm", &env).unwrap();
        home.ensure_created(&team).unwrap();
        let loaded = load_host_state(&team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let mut session = HostSession::from_loaded(team, loaded, home, None);
        session.run_pass(&mut err).unwrap();
        session.close(&mut err).unwrap();
        let home = InstallationHome::resolve("ckpt-rm", &env).unwrap();
        (root, home)
    }

    #[test]
    fn read_model_checkpointed_replays_zero_facts_on_warm_checkpoint() {
        let (_root, home) = setup_home("read-model-ckpt");
        let store = open_readonly_store(&home).unwrap();
        assert!(home.state_dir.join(ENGINE_CHECKPOINT).exists());

        let (warm, _, warm_replayed) =
            open_view_for_home(&home, &store, &Principal::Installation).unwrap();
        assert_eq!(warm_replayed, 0);
        let replayed = Viewed::replay(&store, &Principal::Installation).unwrap();
        assert_eq!(
            warm.snapshot.scope().visible(),
            replayed.snapshot.scope().visible()
        );
        assert_eq!(warm.last_at, replayed.last_at);

        let seat = Principal::Seat(SeatId::new("s-000001").unwrap());
        let (_, _, seat_replayed) = open_view_for_home(&home, &store, &seat).unwrap();
        assert_eq!(seat_replayed, 0);

        let rows = select_with_read_model_for_home(
            &home,
            &store,
            ("SELECT id, state FROM cases ORDER BY id", &Map::new()),
            Now::LastFact,
            &Principal::Installation,
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!("c-000001"));

        fs::remove_file(home.state_dir.join(ENGINE_CHECKPOINT)).unwrap();
        let (cold, _, cold_replayed) =
            open_view_for_home(&home, &store, &Principal::Installation).unwrap();
        assert!(cold_replayed > 0);
        assert_eq!(
            cold.snapshot.scope().visible(),
            warm.snapshot.scope().visible()
        );
    }
}
