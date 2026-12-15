use std::path::Path;
use telar_core::world::{GrantIssuer, PowerKind};
use telar_powers::files::{FilesPower, Fresh, Reservations};

fn main() {
    let kind = PowerKind::Files {
        root: Path::new("/tmp").to_str().unwrap().to_owned(),
    };
    let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
    let state = FilesPower::from_grant(grant).unwrap();
    let fresh = Reservations::prepare(&state, "inst").unwrap();
    let creation = fresh.creation().clone();
    let forged = Fresh { creation };
    let _ = forged;
}
