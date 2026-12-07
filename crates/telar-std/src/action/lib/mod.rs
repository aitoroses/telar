const RENAMED: [(&str, &str); 3] = [
    ("telar.process", "telar.std/action/process/1"),
    ("telar.git-fetch", "telar.std/action/git-fetch/1"),
    ("telar.git-grep-count", "telar.std/action/git-grep-count/1"),
];

pub const GITHUB_PIECES: [&str; 4] = [
    "telar.std/observe/github-checks/1",
    "telar.std/observe/github-pull/1",
    "telar.std/observe/github-unstarted/1",
    "telar.std/action/github-restart-runs/1",
];

#[must_use]
pub fn renamed_action(retired: &str) -> Option<&'static str> {
    RENAMED
        .into_iter()
        .find(|(old, _)| *old == retired)
        .map(|(_, id)| id)
}
