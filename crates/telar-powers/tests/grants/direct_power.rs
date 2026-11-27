use telar_core::world::{GrantIssuer, PowerKind};
use telar_powers::process::ProcessPower;

fn main() {
    let grant = GrantIssuer::new(vec![PowerKind::Process])
        .issue(PowerKind::Process)
        .unwrap();
    let power = ProcessPower { grant };
    let _ = power;
}
