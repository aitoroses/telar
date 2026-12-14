#![expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]

use telar_core::world::TimestampMs;
use telar_view::build::{DiskInput, DiskUsageInput};
use telar_view::doc::{StatusCheckDoc, StatusHeldDoc, StatusPinnedDoc, StatusRunnerErrorDoc};

pub(super) fn sample_status_checks() -> Vec<StatusCheckDoc> {
    vec![
        StatusCheckDoc {
            name: String::from("trail"),
            ok: true,
            detail: None,
        },
        StatusCheckDoc {
            name: String::from("stuck"),
            ok: false,
            detail: Some(String::from("1 stuck")),
        },
    ]
}

pub(super) fn sample_runner_errors(now: TimestampMs) -> Vec<StatusRunnerErrorDoc> {
    vec![StatusRunnerErrorDoc {
        role: String::from("worker"),
        operation: String::from("poll"),
        code: String::from("RUNNER_ERROR"),
        message: String::from("runner unreachable"),
        consecutive_failures: 3,
        since_ms: now.as_i64().saturating_sub(120_000),
        next_retry_at_ms: now.as_i64().saturating_add(20_000),
    }]
}

pub(super) const fn sample_disk_usage() -> DiskInput {
    DiskInput::Complete(DiskUsageInput {
        total_bytes: 13_002_342,
        share_bytes: 2_202_009,
        state_bytes: 10_800_333,
        budget_bytes: 53_687_091_200,
        over_budget: false,
    })
}

pub(super) fn sample_pinned() -> Vec<StatusPinnedDoc> {
    vec![StatusPinnedDoc {
        case: String::from("c-000005"),
        protocol: String::from("outcome"),
        state: String::from("open"),
        version: "a".repeat(64),
        why: String::from("not moved yet"),
    }]
}

pub(super) fn sample_held() -> Vec<StatusHeldDoc> {
    vec![StatusHeldDoc {
        role: String::from("reviewer"),
        case: Some(String::from("c-000003")),
        surface: String::from("telar.std/surface/terminal/1"),
    }]
}
