use super::{Route, Routes, lock};
use serde_json::json;

pub(in super::super) fn set_test_route(
    routes: &Routes,
    seat: &str,
    generation: &str,
    session: &str,
    (cwd, root, path): (&str, &str, &str),
) {
    lock(routes).routes.insert(
        seat.to_owned(),
        Some(Route {
            generation: generation.to_owned(),
            profile: json!({
                "runtime": "telar.std/runtime/acp/1",
                "account": "acct-test",
                "cfg": {
                    "executable": "/bin/echo",
                    "args": [],
                    "env": { "CLAUDE_CONFIG_DIR": root },
                    "transcriptLayout": "claude-project"
                }
            }),
            session: session.to_owned(),
            cwd: cwd.to_owned(),
            root: root.to_owned(),
            path: path.to_owned(),
        }),
    );
}
