use super::census::{Census, Ident, Node, Pinned, open_as};
use super::{Chain, FilesPower, Observation, RetireError, RetireScope, RetireTarget};
use rustix::fs::{FileType, OFlags};
use rustix::process::geteuid;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use telar_core::world::{GrantIssuer, PowerKind};

const DIR: u32 = 0o040_700;
const FILE: u32 = 0o100_600;

fn node(ino: u64, mode: u32, size: u64, links: u64) -> Node {
    let (ident, uid) = (Ident(1, ino), geteuid().as_raw());
    Node {
        ident,
        mount: 7,
        mode,
        uid,
        links,
        size,
    }
}

fn overlap(private: u64, state: u64, census_dirs: [u64; 2]) -> bool {
    let pin = |ino| -> Pinned { (File::open(".").unwrap().into(), node(ino, DIR, 0, 0)) };
    let mut census = Census::default();
    census.dirs.extend(census_dirs.map(|ino| Ident(1, ino)));
    let (out, path, tag) = (pin(1), vec![pin(2), pin(3)], pin(4));
    let (state, private) = (pin(state), Some(pin(private)));
    let ancestry = [3, 2, 1, 0].map(|ino| Ident(1, ino)).to_vec();
    let chain = Chain {
        out,
        state,
        path,
        tag,
        private,
    };
    let seen = Observation {
        chain,
        census,
        ancestry,
    };
    matches!(seen.separate(), Err(RetireError::Rejected(_)))
}

#[test]
fn retire_admit_refuses_a_foreign_owner_another_mount_and_another_type() {
    let ours = node(1, DIR, 0, 0);
    let mut foreign = ours;
    foreign.uid = ours.uid.wrapping_add(1);
    assert_eq!(ours.admit(7, FileType::Directory), Ok(ours));
    for (entry, mount, kind) in [(foreign, 7, DIR), (ours, 8, DIR), (ours, 7, FILE)] {
        let refused = entry.admit(mount, FileType::from_raw_mode(kind));
        assert!(matches!(refused, Err(RetireError::Rejected(_))));
    }
}

#[test]
fn retire_separation_refuses_equivalent_state_and_private_paths_by_identity() {
    assert!(!overlap(9, 8, [3, 5]));
    assert!(overlap(0, 8, [3, 3]) && overlap(2, 8, [3, 3]) && overlap(9, 3, [3, 3]));
    assert!(overlap(9, 8, [3, 8]) && overlap(9, 8, [3, 9]));
}

#[test]
fn retire_select_refuses_a_cache_in_private_state_that_the_grant_spelling_hides() {
    let state = telar_scratch::scratch("retire-unit-spelling").unwrap();
    let cache = state.join("retire/out/cache");
    fs::create_dir_all(&cache).unwrap();
    fs::set_permissions(state.join("retire"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        cache.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    let power = |root: &Path| {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
    };
    let target = RetireTarget {
        instance: "inst".to_owned(),
        key: "k".to_owned(),
        relative: "cache".to_owned(),
        operation: "op1".to_owned(),
    };
    let lexical = RetireScope::new(
        &power(&state.join("retire/out")),
        &power(&state),
        target.clone(),
    );
    assert!(matches!(lexical, Err(RetireError::Invalid(_))));
    let (out, state) = (power(&state.join("retire/out")), power(&state));
    let unspelled = RetireScope { out, state, target };
    assert!(matches!(unspelled.select(), Err(RetireError::Rejected(_))));
}

#[test]
fn retire_census_refuses_a_second_observation_and_a_changed_link_count() {
    let dir = File::open(".").unwrap().into();
    let other = open_as(&dir, ".".as_ref(), node(1, DIR, 0, 0), OFlags::RDONLY);
    assert!(matches!(other, Err(RetireError::Conflict(_))));
    let mut census = Census::default();
    census.file(node(3, FILE, 5, 1)).unwrap();
    assert!(matches!(
        census.file(node(3, FILE, 5, 2)),
        Err(RetireError::Conflict(_))
    ));
}

#[test]
fn retire_census_defers_on_byte_overflow_and_on_unmatched_aliases() {
    let mut census = Census::default();
    census.file(node(1, FILE, u64::MAX, 1)).unwrap();
    let overflow = census.file(node(2, FILE, 1, 1));
    assert!(matches!(overflow, Err(RetireError::Deferred(_))));
    let mut aliased = Census::default();
    aliased.file(node(3, FILE, 5, 2)).unwrap();
    assert!(matches!(aliased.closed(), Err(RetireError::Deferred(_))));
}
