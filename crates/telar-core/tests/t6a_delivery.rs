#[cfg(test)]
mod tests {
    include!("common/mod.rs");

    use telar_core::case::Engine;
    use telar_core::protocol::{InstallationSpec, NonEmptyString, ValidatorRegistry};
    use telar_core::world::{
        GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendVerdict,
    };

    #[derive(Clone, Copy)]
    enum HookMode {
        Absent,
        Send,
    }

    fn spec_json(mode: HookMode) -> String {
        let hook = match mode {
            HookMode::Absent => "",
            HookMode::Send => r#""hooks":{"send":"guild.send"},"#,
        };
        format!(
            r#"{{"format":"telar.spec/1","name":"deliv","governedBy":"ops",{hook}"schemas":{{"d":{{"kind":"struct","fields":{{"project":{{"schema":{{"kind":"string","nonEmpty":true}},"optional":true}}}}}},"m":{{"kind":"struct","fields":{{"text":{{"schema":{{"kind":"string","nonEmpty":true}}}}}}}},"ans":{{"kind":"struct","fields":{{"ok":{{"schema":{{"kind":"boolean"}}}}}}}}}},"classes":{{"ops":{{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}}}},"roles":{{"lead":{{"view":"all"}},"worker":{{"view":"all"}}}},"checks":{{}},"actions":{{}},"messages":{{"note":{{"payload":"m","template":"Note: {{{{text}}}}","ack":{{"kind":"none"}}}}}},"root":"p","protocols":{{"p":{{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{{"name":"finish","from":"open","to":"done","needs":[{{"kind":"answer","roles":["lead"],"shape":"ans"}}],"then":[]}}]}}}},"roster":{{"seating":{{}},"caps":{{}},"grants":{{}}}}}}"#
        )
    }

    struct DenySecretGate;

    impl SendGate for DenySecretGate {
        fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError> {
            if input.rendered.contains("secret") {
                let reason =
                    NonEmptyString::new("contains secret").map_err(|err| GateError::Failed {
                        message: err.to_string(),
                    })?;
                Ok(SendVerdict::Deny { reason })
            } else {
                Ok(SendVerdict::Allow)
            }
        }
    }

    fn gate_for(mode: HookMode) -> Option<Box<dyn SendGate>> {
        match mode {
            HookMode::Absent => None,
            HookMode::Send => Some(Box::new(DenySecretGate)),
        }
    }

    #[test]
    fn a_declared_send_hook_without_a_gate_never_delivers() {
        let fresh = |mode: HookMode, gate: Option<Box<dyn SendGate>>| {
            Engine::new(
                InstallationSpec::from_json(&spec_json(mode)).unwrap(),
                TestStore::default(),
                ManualClock::new(TimestampMs::new(10)),
                ValidatorRegistry::new(),
                (Box::new(NoEvaluators), gate),
            )
            .map(|_| ())
            .map_err(|err| err.code())
        };
        assert_eq!(fresh(HookMode::Send, None), Err("SEND_GATE_REQUIRED"));
        assert_eq!(
            fresh(HookMode::Absent, Some(Box::new(DenySecretGate))),
            Err("SEND_GATE_UNDECLARED")
        );
        assert_eq!(fresh(HookMode::Absent, None), Ok(()));
        assert_eq!(fresh(HookMode::Send, gate_for(HookMode::Send)), Ok(()));
    }
}
