use telar_core::world::{Grant, PowerKind};

fn main() {
    let grant = Grant {
        kind: PowerKind::Files,
    };
    let _ = grant;
}
