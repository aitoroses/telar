#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use telar_core::case::MissingNeed;
    use telar_core::protocol::{CaseId, ProtocolName};
    use telar_view::build::format_missing_need_scoped;

    fn id(n: &str) -> CaseId {
        CaseId::new(n).unwrap()
    }

    fn children(open: &[&str], cancelled: &[&str]) -> MissingNeed {
        MissingNeed::Children {
            protocol: Some(ProtocolName::new("task").unwrap()),
            open: open.iter().map(|n| id(n)).collect(),
            cancelled: cancelled.iter().map(|n| id(n)).collect(),
        }
    }

    #[test]
    fn cancelled_children_without_a_closed_replacement_are_named() {
        let need = children(&["c-000004"], &["c-000002", "c-000003"]);
        assert_eq!(
            format_missing_need_scoped(&need, None, None),
            "waiting on child task (c-000004); cancelled c-000002, c-000003 with no closed replacement"
        );
        let visible = BTreeSet::from([id("c-000002")]);
        assert_eq!(
            format_missing_need_scoped(
                &children(&[], &["c-000002", "c-000003"]),
                None,
                Some(&visible)
            ),
            "waiting on child task; cancelled c-000002, 1 other case with no closed replacement"
        );
    }

    #[test]
    fn children_with_no_cancelled_part_render_as_before() {
        let need = children(&["c-000004"], &[]);
        assert_eq!(
            format_missing_need_scoped(&need, None, None),
            "waiting on child task (c-000004)"
        );
    }
}
