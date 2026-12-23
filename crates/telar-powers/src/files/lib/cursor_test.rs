use super::{CursorItem, DirCursor, OpenCursor};
use std::fs;
use std::path::PathBuf;

#[test]
fn metadata_stays_with_the_enumerated_directory_after_rename() {
    let root = telar_scratch::scratch("cursor-rename").unwrap();
    let path = root.join("active");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("item"), b"original").unwrap();
    let OpenCursor::Ready(mut cursor) =
        DirCursor::open(path.clone(), PathBuf::from("active"), &|_| false).unwrap()
    else {
        panic!("expected an open directory");
    };

    fs::rename(&path, root.join("moved")).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("item"), b"new").unwrap();
    assert!(matches!(
        cursor.next_item(&|_| false).unwrap(),
        Some(CursorItem::File { len: 8 })
    ));
    assert!(cursor.next_item(&|_| false).unwrap().is_none());
}
