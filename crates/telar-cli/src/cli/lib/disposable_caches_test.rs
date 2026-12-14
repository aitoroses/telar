#[cfg(test)]
mod tests {
    use super::super::disposable_caches::{
        DisposableCache, DisposableOwner, check_disposable_caches,
    };
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{FilesGrantDecl, FilesGrantMode, GranteeGrants};

    fn grants() -> BTreeMap<String, GranteeGrants> {
        let files = |roots: &[(&str, FilesGrantMode)]| GranteeGrants {
            files: roots
                .iter()
                .map(|(root, mode)| FilesGrantDecl {
                    root: (*root).to_owned(),
                    mode: *mode,
                })
                .collect(),
            ..GranteeGrants::default()
        };
        BTreeMap::from([
            (
                String::from("guild"),
                files(&[
                    ("config", FilesGrantMode::Read),
                    ("cache", FilesGrantMode::ReadWrite),
                    ("ro", FilesGrantMode::Read),
                ]),
            ),
            (
                String::from("other"),
                files(&[("cache", FilesGrantMode::ReadWrite)]),
            ),
            (String::from("rooted"), GranteeGrants::default()),
        ])
    }

    fn entry(grantee: &str, root: &str, path: &str, owner: &str) -> Value {
        json!({ "grantee": grantee, "root": root, "path": path, "owner": owner })
    }

    fn check(entries: &Value) -> Result<usize, String> {
        check_disposable_caches(
            &json!({ "name": "x", "disposableCaches": entries }),
            &grants(),
        )
        .map(|caches| caches.len())
    }

    fn caches(entries: Vec<Value>) -> Vec<DisposableCache> {
        let config = json!({ "name": "x", "disposableCaches": Value::Array(entries) });
        check_disposable_caches(&config, &grants()).unwrap()
    }

    fn refused(entries: &Value, needle: &str) {
        let err = check(entries).expect_err(&entries.to_string());
        assert!(err.contains(needle), "{entries}: {err}");
    }

    #[test]
    fn omission_and_empty_list_declare_nothing() {
        assert_eq!(
            check_disposable_caches(&json!({ "name": "x" }), &grants()),
            Ok(Vec::new())
        );
        assert_eq!(check(&json!([])), Ok(0));
    }

    #[test]
    fn exact_shared_path_and_seat_template_are_accepted() {
        let both = json!([
            entry("guild", "cache", "telar/cargo-target", "shared"),
            entry("guild", "cache", "telar/cargo-target-{seat}", "ended-seat"),
            entry("guild", "cache", "build/{seat}/output", "ended-seat"),
        ]);
        assert_eq!(check(&both), Ok(3));
    }

    #[test]
    fn malformed_fields_are_refused_with_the_entry_index() {
        let ok = entry("guild", "cache", "a", "shared");
        refused(&Value::Null, "disposableCaches must be an array");
        refused(
            &json!([ok, "text"]),
            "disposableCaches[1] must be an object",
        );
        refused(
            &json!([{ "grantee": "guild", "root": "cache", "path": "a", "owner": "shared", "maxBytes": 1 }]),
            "disposableCaches[0].maxBytes is not a supported field",
        );
        refused(
            &json!([{ "grantee": "guild", "root": "cache", "owner": "shared" }]),
            "disposableCaches[0].path is required",
        );
        refused(
            &json!([entry("guild", "cache", "a", "busy")]),
            ".owner \"busy\"",
        );
    }

    #[test]
    fn grants_must_be_read_write_files_grants_of_the_same_grantee() {
        refused(&json!([entry("guild", "ro", "a", "shared")]), "read-only");
        refused(
            &json!([entry("guild", "config", "a", "shared")]),
            "\"config\"",
        );
        refused(
            &json!([entry("rooted", "cache", "a", "shared")]),
            "no files grant",
        );
        refused(
            &json!([entry("nobody", "cache", "a", "shared")]),
            "no files grant",
        );
        refused(
            &json!([entry("guild", "elsewhere", "a", "shared")]),
            "no files grant",
        );
    }

    #[test]
    fn paths_must_be_normal_relative_portable_names() {
        for bad in [
            "", "/abs", "a/", "a//b", "./a", "a/./b", "../x", "a/../b", "a/*", "a?", "[ab]",
            "a\\b", "a b", ".hidden", "a\u{1}", "{other}", "a{seat", "é",
        ] {
            refused(
                &json!([entry("guild", "cache", bad, "shared")]),
                "disposableCaches[0].path",
            );
        }
    }

    #[test]
    fn seat_tokens_match_the_owner_exactly() {
        refused(
            &json!([entry("guild", "cache", "t-{seat}", "shared")]),
            "exactly 0 time(s)",
        );
        refused(
            &json!([entry("guild", "cache", "t", "ended-seat")]),
            "exactly 1 time(s)",
        );
        refused(
            &json!([entry("guild", "cache", "t-{seat}{seat}", "ended-seat")]),
            "exactly 1 time(s)",
        );
        refused(
            &json!([entry("guild", "cache", "{seat}/{seat}", "ended-seat")]),
            "exactly 1 time(s)",
        );
    }

    #[test]
    fn overlapping_trees_are_refused_across_grantees() {
        let shared = entry("guild", "cache", "telar/cargo-target", "shared");
        let cases = [
            entry("other", "cache", "telar/cargo-target", "shared"),
            entry("guild", "cache", "telar", "shared"),
            entry("guild", "cache", "telar/cargo-target/debug", "shared"),
            entry("guild", "cache", "TELAR/Cargo-Target", "shared"),
        ];
        for second in cases {
            refused(
                &json!([shared.clone(), second]),
                "disposableCaches[1] overlaps disposableCaches[0]",
            );
        }
        let template = entry("guild", "cache", "t/x-{seat}", "ended-seat");
        for second in [
            entry("guild", "cache", "t/x-s-000042", "shared"),
            entry("guild", "cache", "t/x-S-1234567/deep", "shared"),
            entry("other", "cache", "t/x-{seat}", "ended-seat"),
            entry("guild", "cache", "t/x-{seat}/deep", "ended-seat"),
            entry("guild", "cache", "t/x-{seat}0", "ended-seat"),
            entry("guild", "cache", "t", "shared"),
        ] {
            refused(
                &json!([template.clone(), second]),
                "disposableCaches[1] overlaps disposableCaches[0]",
            );
        }
    }

    #[test]
    fn templates_that_name_one_directory_for_two_seats_overlap() {
        let pairs = [
            ("build/{seat}-x-s-000002", "build/s-000001-x-{seat}"),
            ("build/{seat}-x-s-000002", "build/s-000001-x-{seat}/child"),
            ("build/{seat}-x-s-000002/child", "build/s-000001-x-{seat}"),
            ("a-{seat}-b-s-000001", "a-s-1234567-b-{seat}"),
            ("{seat}", "{seat}"),
            (
                "build/{seat}-x-s-000002",
                "build/s-18446744073709551615-x-{seat}",
            ),
        ];
        for (first, second) in pairs {
            refused(
                &json!([
                    entry("guild", "cache", first, "ended-seat"),
                    entry("other", "cache", second, "ended-seat"),
                ]),
                "disposableCaches[1] overlaps disposableCaches[0]",
            );
        }
        let disjoint = [
            ("build/{seat}-x-s-000002", "build/s-000001-y-{seat}"),
            (
                "build/{seat}-x-s-000002",
                "build/s-18446744073709551616-x-{seat}",
            ),
            (
                "build/{seat}-x-s-000002",
                "build/s-99999999999999999999-x-{seat}",
            ),
            ("build/{seat}-x", "build/s-000001-{seat}"),
            ("a-{seat}", "a-{seat}-b"),
            ("a-{seat}-b", "a-s-1234567-b-{seat}-b"),
        ];
        for (first, second) in disjoint {
            let pair = json!([
                entry("guild", "cache", first, "ended-seat"),
                entry("other", "cache", second, "ended-seat"),
            ]);
            assert_eq!(check(&pair), Ok(2), "{first} vs {second}");
        }
    }

    #[test]
    fn literals_meet_a_template_only_at_a_seat_capture_would_accept() {
        let template = entry("guild", "cache", "t/{seat}", "ended-seat");
        for (literal, meets) in [
            ("t/s-18446744073709551615", true),
            ("t/s-18446744073709551616", false),
            ("t/s-99999999999999999999", false),
            ("t/S-000042/deep", true),
            ("t/s-00000042", false),
        ] {
            let pair = json!([template.clone(), entry("other", "cache", literal, "shared")]);
            if meets {
                refused(&pair, "disposableCaches[1] overlaps disposableCaches[0]");
            } else {
                assert_eq!(check(&pair), Ok(2), "{literal}");
            }
        }
        let caches = caches(vec![template]);
        let [cache] = caches.as_slice() else {
            panic!("{caches:?}");
        };
        assert!(cache.capture_seat("t/s-18446744073709551615").is_some());
        assert!(cache.capture_seat("t/s-18446744073709551616").is_none());
    }

    #[test]
    fn sibling_trees_that_never_meet_are_accepted() {
        let accepted = json!([
            entry("guild", "cache", "telar/cargo-target", "shared"),
            entry("guild", "cache", "telar/cargo-target-2", "shared"),
            entry("guild", "cache", "telar/cargo-target-{seat}", "ended-seat"),
            entry("guild", "cache", "telar/x-s-00001", "shared"),
            entry("guild", "cache", "telar/x-s-0000001", "shared"),
            entry("guild", "cache", "telar/x-{seat}", "ended-seat"),
            entry("guild", "cache", "telar/{seat}", "ended-seat"),
            entry("guild", "cache", "telar/y-{seat}-a", "ended-seat"),
            entry("guild", "cache", "telar/y-{seat}-b", "ended-seat"),
        ]);
        assert_eq!(check(&accepted), Ok(9));
    }

    #[test]
    fn seat_capture_accepts_only_the_canonical_spelling() {
        let caches = caches(vec![
            entry("guild", "cache", "telar/cargo-target-{seat}", "ended-seat"),
            entry("guild", "cache", "build/{seat}/output", "ended-seat"),
            entry("guild", "cache", "telar/shared", "shared"),
        ]);
        let [prefixed, whole, shared] = caches.as_slice() else {
            panic!("{caches:?}");
        };
        let capture = |cache: &DisposableCache, path: &str| {
            cache.capture_seat(path).map(|s| s.as_str().to_owned())
        };
        assert_eq!(
            capture(prefixed, "telar/cargo-target-s-000671").as_deref(),
            Some("s-000671")
        );
        assert_eq!(
            capture(whole, "build/s-1234567/output").as_deref(),
            Some("s-1234567")
        );
        for alias in [
            "telar/cargo-target-s-671",
            "telar/cargo-target-s-0000671",
            "telar/cargo-target-S-000671",
            "telar/cargo-target-s-+00671",
            "telar/cargo-target-s-",
            "telar/cargo-target-s-000671/x",
            "telar/cargo-target-s-99999999999999999999",
            "telar/cargo-target",
        ] {
            assert_eq!(capture(prefixed, alias), None, "{alias}");
        }
        assert_eq!(capture(whole, "build/s-000001/s-000002/output"), None);
        assert_eq!(capture(shared, "telar/shared"), None);
        assert_eq!(shared.owner(), DisposableOwner::Shared);
    }

    #[test]
    fn declaration_keys_are_framed_and_independent_of_order() {
        let first = caches(vec![
            entry("guild", "cache", "a", "shared"),
            entry("guild", "cache", "b-{seat}", "ended-seat"),
        ]);
        let second = caches(vec![
            entry("guild", "cache", "b-{seat}", "ended-seat"),
            entry("guild", "cache", "a", "shared"),
        ]);
        let keys = |caches: &[DisposableCache]| {
            let mut keys: Vec<String> = caches.iter().map(DisposableCache::key).collect();
            keys.sort();
            keys
        };
        assert_eq!(keys(&first), keys(&second));
        assert_eq!(
            keys(&first),
            vec![
                "disposable-cache/1:5:guild:5:cache:10:ended-seat:8:b-{seat}",
                "disposable-cache/1:5:guild:5:cache:6:shared:1:a",
            ]
        );
    }
}
