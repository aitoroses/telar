use super::HeldLock;
use std::fs::OpenOptions;

#[test]
fn a_dropped_lock_is_free_while_a_child_still_holds_its_descriptor() {
    let dir = telar_scratch::scratch("held-lock").unwrap();
    let path = dir.join("seat.lock");
    let open = || {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .unwrap()
    };
    let file = open();
    file.try_lock().unwrap();
    let held = HeldLock(file);
    let inherited = held.0.try_clone().unwrap();
    drop(held);
    assert!(open().try_lock().is_ok());
    drop(inherited);
}
