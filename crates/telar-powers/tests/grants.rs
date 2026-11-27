#[cfg(test)]
mod tests {
    use telar_core::world::{GrantError, GrantIssuer, PowerKind};
    use telar_powers::clock::ClockPower;
    use telar_powers::files::FilesPower;
    use telar_powers::network::NetworkPower;
    use telar_powers::process::ProcessPower;

    #[test]
    fn powers_cannot_be_constructed_without_a_grant() {
        trybuild::TestCases::new().compile_fail("tests/grants/*.rs");
    }

    #[test]
    fn each_power_accepts_only_its_own_grant() {
        let issuer = GrantIssuer::new(vec![
            PowerKind::Clock,
            PowerKind::Files,
            PowerKind::Network,
            PowerKind::Process,
        ]);
        let clock = issuer.issue(PowerKind::Clock).unwrap();
        let files = issuer.issue(PowerKind::Files).unwrap();
        let network = issuer.issue(PowerKind::Network).unwrap();
        let process = issuer.issue(PowerKind::Process).unwrap();

        let empty = GrantIssuer::new(Vec::new());
        assert_eq!(
            empty.issue(PowerKind::Process).unwrap_err(),
            GrantError::NotGranted {
                kind: PowerKind::Process,
            }
        );

        assert_eq!(ClockPower::from_grant(clock).unwrap().grant(), clock);
        assert_eq!(FilesPower::from_grant(files).unwrap().grant(), files);
        assert_eq!(NetworkPower::from_grant(network).unwrap().grant(), network);
        assert_eq!(ProcessPower::from_grant(process).unwrap().grant(), process);

        assert_eq!(
            ProcessPower::from_grant(files).unwrap_err(),
            GrantError::WrongPower {
                expected: PowerKind::Process,
                actual: PowerKind::Files,
            }
        );
        assert_eq!(
            FilesPower::from_grant(network).unwrap_err(),
            GrantError::WrongPower {
                expected: PowerKind::Files,
                actual: PowerKind::Network,
            }
        );
        assert_eq!(
            NetworkPower::from_grant(clock).unwrap_err(),
            GrantError::WrongPower {
                expected: PowerKind::Network,
                actual: PowerKind::Clock,
            }
        );
        assert_eq!(
            ClockPower::from_grant(process).unwrap_err(),
            GrantError::WrongPower {
                expected: PowerKind::Clock,
                actual: PowerKind::Process,
            }
        );
    }
}
