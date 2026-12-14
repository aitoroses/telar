#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::Path;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::{
        FilesPower, list_private_names, read_durable_private, read_private, remove_private,
        replace_private,
    };
    use telar_scratch::scratch;

    fn files_at(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        found.sort();
        found
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn durable_replace_creates_a_private_dir_and_file_and_leaves_no_staging() {
        let state = scratch("durable-create").unwrap();
        let dir = state.join("requests");
        let files = files_at(&dir);
        replace_private(&files, "s-1.json", b"one").unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("s-1.json")), 0o600);
        assert_eq!(read_private(&files, "s-1.json", 16).unwrap(), b"one");
        replace_private(&files, "s-1.json", b"two").unwrap();
        assert_eq!(read_private(&files, "s-1.json", 16).unwrap(), b"two");
        assert_eq!(names(&dir), ["s-1.json"]);
    }

    #[test]
    fn durable_replace_sweeps_only_this_name_staging_residue() {
        let state = scratch("durable-residue").unwrap();
        let dir = state.join("requests");
        let files = files_at(&dir);
        replace_private(&files, "s-1.json", b"one").unwrap();
        for stale in [".s-1.json.crash1", ".s-2.json.live"] {
            fs::write(dir.join(stale), "partial").unwrap();
            fs::set_permissions(dir.join(stale), Permissions::from_mode(0o600)).unwrap();
        }
        replace_private(&files, "s-1.json", b"two").unwrap();
        assert_eq!(names(&dir), [".s-2.json.live", "s-1.json"]);
        assert!(remove_private(&files, "s-2.json").is_ok_and(|gone| !gone));
        assert_eq!(names(&dir), ["s-1.json"]);
    }

    #[test]
    fn durable_replace_refuses_links_specials_shared_modes_and_bad_names() {
        let state = scratch("durable-refuse").unwrap();
        let dir = state.join("requests");
        let files = files_at(&dir);
        replace_private(&files, "s-1.json", b"one").unwrap();
        fs::hard_link(dir.join("s-1.json"), dir.join("twin")).unwrap();
        assert!(replace_private(&files, "s-1.json", b"two").is_err());
        assert!(read_private(&files, "s-1.json", 16).is_err());
        fs::remove_file(dir.join("twin")).unwrap();
        symlink(dir.join("s-1.json"), dir.join("s-2.json")).unwrap();
        assert!(replace_private(&files, "s-2.json", b"two").is_err());
        fs::create_dir(dir.join(".s-3.json.dir")).unwrap();
        assert!(replace_private(&files, "s-3.json", b"two").is_err());
        fs::set_permissions(dir.join("s-1.json"), Permissions::from_mode(0o640)).unwrap();
        assert!(replace_private(&files, "s-1.json", b"two").is_err());
        fs::set_permissions(dir.join("s-1.json"), Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&dir, Permissions::from_mode(0o750)).unwrap();
        assert!(replace_private(&files, "s-1.json", b"two").is_err());
        fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
        for bad in ["", ".", "..", "a/b"] {
            assert!(replace_private(&files, bad, b"x").is_err(), "{bad:?}");
        }
        assert_eq!(read_private(&files, "s-1.json", 16).unwrap(), b"one");
    }

    #[test]
    fn durable_remove_deletes_the_file_and_its_residue_and_tolerates_absence() {
        let state = scratch("durable-remove").unwrap();
        let dir = state.join("requests");
        let files = files_at(&dir);
        assert!(remove_private(&files, "s-1.json").is_ok_and(|gone| !gone));
        assert!(!dir.exists());
        replace_private(&files, "s-1.json", b"one").unwrap();
        fs::write(dir.join(".s-1.json.crash"), "partial").unwrap();
        fs::set_permissions(dir.join(".s-1.json.crash"), Permissions::from_mode(0o600)).unwrap();
        assert!(remove_private(&files, "s-1.json").unwrap());
        assert_eq!(names(&dir), Vec::<String>::new());
        replace_private(&files, "s-1.json", b"one").unwrap();
        symlink(dir.join("s-1.json"), dir.join("s-2.json")).unwrap();
        assert!(remove_private(&files, "s-2.json").is_err());
        assert!(dir.join("s-1.json").exists());
    }

    #[test]
    fn durable_list_private_names_discovers_entries_without_following_symlinks() {
        let state = scratch("durable-list-names").unwrap();
        let dir = state.join("requests");
        let files = files_at(&dir);
        assert_eq!(list_private_names(&files).unwrap(), Vec::<String>::new());
        assert!(!dir.exists());
        replace_private(&files, "s-2.json", b"two").unwrap();
        symlink(state.join("missing"), dir.join("s-1.json")).unwrap();
        fs::create_dir(dir.join("s-3.json")).unwrap();
        assert_eq!(
            list_private_names(&files).unwrap(),
            vec!["s-1.json", "s-2.json", "s-3.json"]
        );
        assert_eq!(
            read_durable_private(&files, "s-2.json", 16).unwrap(),
            b"two"
        );
        assert!(read_durable_private(&files, "s-1.json", 16).is_err());
    }
}
