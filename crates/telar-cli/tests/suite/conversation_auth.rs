#[cfg(test)]
mod tests {
    use crate::conversation_kit::{
        CHAT, INSTANCE, OPERATOR_KEY, Rig, SEAT, UI_KEY, WRONG_KEY, authority, write_key,
    };
    use core::time::Duration;
    use std::fs;
    use telar_cli::cli::ConversationDriver;

    const WAIT: Duration = Duration::from_secs(20);

    #[test]
    fn surface_and_operator_grants_issue_after_mutual_proof() {
        let mut rig = Rig::new("auth-ok", None);
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        assert_eq!(ui.binding["instance"], INSTANCE);
        assert_eq!(ui.binding["seat"], SEAT);
        assert_eq!(ui.binding["generation"], "gen-1");
        let mut op = rig.ui();
        op.handshake(&mut rig, "operator", OPERATOR_KEY);
        assert_eq!(op.recv(&mut rig).unwrap()["result"], "NO_CLIENT");
        let focus = rig.focus(WAIT);
        let err = rig.finish(focus).unwrap_err();
        assert!(err.starts_with("CONVERSATION_NO_CLIENT"), "{err}");
    }

    #[test]
    fn replayed_proof_swapped_scope_and_unknown_binding_are_refused() {
        let mut rig = Rig::new("auth-bad", None);
        let mut first = rig.ui();
        first.handshake(&mut rig, "surface", UI_KEY);
        let replayed = first.last_proof.clone();
        let mut replay = rig.ui();
        let refused = replay.handshake_as(&mut rig, ("surface", SEAT), UI_KEY, Some(&replayed));
        assert_eq!(refused, "UNAUTHORIZED");
        assert!(replay.closed(&mut rig));
        let mut swapped = rig.ui();
        let err = swapped.handshake_as(&mut rig, ("operator", SEAT), UI_KEY, None);
        assert_eq!(err, "UNAUTHORIZED");
        let mut wrong = rig.ui();
        let err = wrong.handshake_as(&mut rig, ("surface", SEAT), WRONG_KEY, None);
        assert_eq!(err, "UNAUTHORIZED");
        let mut other = rig.ui();
        let err = other.handshake_as(&mut rig, ("surface", "s-999999"), UI_KEY, None);
        assert_eq!(err, "UNKNOWN_BINDING");
    }

    #[test]
    fn missing_or_reused_keys_refuse_the_route() {
        let mut rig = Rig::new("auth-keys", None);
        for entry in fs::read_dir(&rig.keys.host).unwrap() {
            fs::remove_file(entry.unwrap().path()).unwrap();
        }
        write_key(&rig.keys.host, "operator", "", OPERATOR_KEY);
        let mut ui = rig.ui();
        let err = ui.handshake_as(&mut rig, ("surface", SEAT), UI_KEY, None);
        assert_eq!(err, "UNAUTHORIZED");
        write_key(&rig.keys.host, "surface", CHAT, OPERATOR_KEY);
        let mut reused = rig.ui();
        let err = reused.handshake_as(&mut rig, ("operator", SEAT), OPERATOR_KEY, None);
        assert_eq!(err, "UNAUTHORIZED");
    }

    #[test]
    fn rotation_revokes_a_live_grant_and_a_new_key_reconnects() {
        let mut rig = Rig::new("auth-rotate", None);
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        write_key(&rig.keys.host, "surface", CHAT, WRONG_KEY);
        rig.ep.set_authority(authority("gen-1"));
        assert!(ui.closed(&mut rig));
        let mut fresh = rig.ui();
        fresh.handshake(&mut rig, "surface", WRONG_KEY);
        rig.ep.set_authority(authority("gen-2"));
        assert!(fresh.closed(&mut rig));
    }
}
