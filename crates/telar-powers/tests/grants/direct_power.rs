use telar_core::world::{GrantIssuer, PowerKind};
use telar_powers::process::ProcessPower;

fn main() {
    let kind = PowerKind::Process {
        allowed_execs: Vec::new(),
    };
    let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
    let power = ProcessPower { grant };
    let _ = power;
}
