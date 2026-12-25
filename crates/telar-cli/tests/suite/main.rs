mod acp_idle;
mod acp_live;
mod acp_live_switch;
mod acp_quota;
mod acp_release_cache;
mod acp_runtime;
mod acp_stalls;
mod acp_turns;
mod adopt_cli;
mod advisory_checks;
mod ask_reply;
mod attach;
mod attach_claude;
mod attach_conversation;
mod attach_recovery;
mod build_cli;
mod case_checkpoint_proof;
mod case_view_proof;
mod cases_view_proof;
mod checkpoint_cli;
mod clap_edge_proof;
mod cli_apply;
mod cli_configuration;
mod cli_js_plugins;
mod cli_plugin_check;
mod cli_plugins;
mod cli_scenarios;
mod context_cli;
mod conversation_activity;
mod conversation_auth;
mod conversation_focus;
mod conversation_hardening;
mod conversation_history;
mod conversation_kit;
mod conversation_lifecycle;
mod conversation_pairs;
mod conversation_progress;
mod conversation_proofs;
mod conversation_register;
mod conversation_requests;
mod conversation_requests_host;
mod conversation_requests_reconcile;
mod conversation_stream;
#[cfg(test)]
mod conversation_submit;
mod conversation_submit_cases;
mod conversation_submit_support;
mod conversation_traces;
mod conversation_transport;
mod conversation_wire;
mod disk_denied_cli;
mod disk_denied_watch_cli;
mod disposable_caches_cli;
mod explore_cli;
mod gate_incidents;
mod host_actions;
mod host_cli;
mod host_files_power;
mod host_grants;
mod host_idle_budget;
mod host_js_observers;
mod host_network_power;
mod host_observers;
mod host_runners;
mod host_sources;
mod multi_instance_cli;
mod no_instance_cli;
mod polled_read_retry;
mod query_cache_host_cost;
mod query_cli;
mod read_power;
mod readme_walk;
mod recovery_fixture;
mod recovery_r1;
mod recovery_r2;
mod recovery_r3;
mod replay_explore_cli;
mod retire_cli;
mod scenario_network;
mod scenario_observers;
mod scenario_sources;
mod seam_ids;
mod seating_cli;
mod send_cli;
mod show_cli;
mod show_parity;
mod status_cli;
mod status_holder_link;
mod status_surface;
mod status_unseated;
mod status_your_turn;
mod stuck_escalation;
mod support;
mod t5a_exact_int;
mod t6a_draft_cli;
mod t9a_acks_cli;
mod t9a_draft_cli;
mod telar_skill;
mod test_cli;
mod trail_schema;
mod turn_admission;
mod upgrade_cli;
mod wait_withdraw_cli;
mod watch_links_completion;
mod worktree_match;

#[test]
#[expect(
    clippy::tests_outside_test_module,
    reason = "exact root test names required by proofChecks"
)]
fn runner_backoff_skips_attempts_inside_window() {
    host_runners::tests::run_runner_backoff_skips_attempts_inside_window();
}

#[test]
#[expect(
    clippy::tests_outside_test_module,
    reason = "exact root test names required by proofChecks"
)]
fn runner_failure_surfaces_once_as_stuck_notice() {
    host_runners::tests::run_runner_failure_surfaces_once_as_stuck_notice();
}

#[test]
#[expect(
    clippy::tests_outside_test_module,
    reason = "exact root test names required by proofChecks"
)]
fn runner_failure_in_status_and_check() {
    host_runners::tests::run_runner_failure_in_status_and_check();
}

#[test]
#[expect(
    clippy::tests_outside_test_module,
    reason = "exact root test names required by proofChecks"
)]
fn runner_success_clears_failure_state() {
    host_runners::tests::run_runner_success_clears_failure_state();
}

#[test]
#[expect(
    clippy::tests_outside_test_module,
    reason = "exact root test names required by proofChecks"
)]
fn retire_bypasses_runner_backoff() {
    host_runners::tests::run_retire_bypasses_runner_backoff();
}
