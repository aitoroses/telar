#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdAction {
    Network,
    GitPush,
    GithubChecks,
    GithubMerge,
}

const RENAMED: [(&str, &str); 7] = [
    ("telar.process", "telar.std/action/process/1"),
    ("telar.network", "telar.std/action/network/1"),
    ("telar.git-push", "telar.std/action/git-push/1"),
    ("telar.git-fetch", "telar.std/action/git-fetch/1"),
    ("telar.git-grep-count", "telar.std/action/git-grep-count/1"),
    ("telar.github-checks", "telar.std/action/github-checks/1"),
    ("telar.github-merge", "telar.std/action/github-merge/1"),
];

impl StdAction {
    pub const ALL: [Self; 4] = [
        Self::Network,
        Self::GitPush,
        Self::GithubChecks,
        Self::GithubMerge,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Network => "telar.std/action/network/1",
            Self::GitPush => "telar.std/action/git-push/1",
            Self::GithubChecks => "telar.std/action/github-checks/1",
            Self::GithubMerge => "telar.std/action/github-merge/1",
        }
    }

    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }
}

pub const GITHUB_PIECES: [&str; 3] = [
    StdAction::GithubChecks.id(),
    StdAction::GithubMerge.id(),
    "telar.std/observe/github-checks/1",
];

#[must_use]
pub fn renamed_action(retired: &str) -> Option<&'static str> {
    RENAMED
        .into_iter()
        .find(|(old, _)| *old == retired)
        .map(|(_, id)| id)
}
