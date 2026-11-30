#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdAction {
    Process,
    Network,
    GitPush,
    GitFetch,
    GitGrepCount,
    GithubChecks,
    GithubMerge,
}

impl StdAction {
    pub const ALL: [Self; 7] = [
        Self::Process,
        Self::Network,
        Self::GitPush,
        Self::GitFetch,
        Self::GitGrepCount,
        Self::GithubChecks,
        Self::GithubMerge,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Process => "telar.std/action/process/1",
            Self::Network => "telar.std/action/network/1",
            Self::GitPush => "telar.std/action/git-push/1",
            Self::GitFetch => "telar.std/action/git-fetch/1",
            Self::GitGrepCount => "telar.std/action/git-grep-count/1",
            Self::GithubChecks => "telar.std/action/github-checks/1",
            Self::GithubMerge => "telar.std/action/github-merge/1",
        }
    }

    const fn retired_id(self) -> &'static str {
        match self {
            Self::Process => "telar.process",
            Self::Network => "telar.network",
            Self::GitPush => "telar.git-push",
            Self::GitFetch => "telar.git-fetch",
            Self::GitGrepCount => "telar.git-grep-count",
            Self::GithubChecks => "telar.github-checks",
            Self::GithubMerge => "telar.github-merge",
        }
    }

    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }

    #[must_use]
    pub fn renamed_from(retired: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|action| action.retired_id() == retired)
    }
}
