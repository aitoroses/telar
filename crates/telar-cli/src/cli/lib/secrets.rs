use super::home::read_env;
use super::refusal::cli_refusal;
use core::time::Duration;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use telar_core::case::Refusal;
use telar_core::protocol::{
    GITHUB_API_AUTHORITY, GITHUB_TOKEN_SECRET_REF, SecretRef, parse_secret_ref,
};
use telar_core::world::{AllowedCommand, GrantIssuer, NetworkScheme, PowerKind};
use telar_powers::process::{CommandRequest, ProcessPower};
use telar_std::action::GITHUB_PIECES;
use telar_std::host::PieceId;

const GH_TOKEN_TIMEOUT: Duration = Duration::from_secs(5);
const SYSTEM_GH_PATHS: &[&str] = &["/opt/homebrew/bin/gh", "/usr/local/bin/gh", "/usr/bin/gh"];

struct GithubTokenCache {
    slot: Mutex<Option<String>>,
}

impl GithubTokenCache {
    const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }

    fn get_or_init(&self, resolve: impl FnOnce() -> Option<String>) -> Option<String> {
        if let Ok(guard) = self.slot.lock()
            && let Some(tok) = guard.as_ref()
        {
            return Some(tok.clone());
        }
        let resolved = resolve()?;
        if let Ok(mut guard) = self.slot.lock() {
            *guard = Some(resolved.clone());
        }
        Some(resolved)
    }
}

static GITHUB_TOKEN_CACHE: GithubTokenCache = GithubTokenCache::new();

pub(super) fn gets_github_token(piece: &PieceId, scheme: NetworkScheme, authority: &str) -> bool {
    GITHUB_PIECES.contains(&piece.as_str())
        && scheme == NetworkScheme::Https
        && authority.eq_ignore_ascii_case(GITHUB_API_AUTHORITY)
}

pub(super) fn github_token() -> Option<String> {
    GITHUB_TOKEN_CACHE.get_or_init(|| {
        let gh = read_env("GH_TOKEN");
        let github = read_env("GITHUB_TOKEN");
        let path_var = read_env("PATH");
        resolve_github_token_with(gh.as_deref(), github.as_deref(), || {
            gh_auth_token_from_candidates(&gh_candidates(path_var.as_deref()))
        })
    })
}

pub(super) fn resolve_env_secret(secret_ref: &str) -> Result<String, Refusal> {
    resolve_env_secret_with(secret_ref, read_env)
}

pub(super) fn resolve_env_secret_with(
    secret_ref: &str,
    read_var: impl FnOnce(&str) -> Option<String>,
) -> Result<String, Refusal> {
    let Some(SecretRef::Env(name)) = parse_secret_ref(secret_ref) else {
        return Err(invalid_secret_ref(secret_ref));
    };
    let Some(raw) = read_var(name) else {
        return Err(env_secret_not_found(secret_ref, name));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(env_secret_not_found(secret_ref, name));
    }
    if has_header_unsafe_chars(trimmed) {
        return Err(env_secret_invalid(name));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn github_auth_missing(status: u16) -> Refusal {
    cli_refusal(
        "GITHUB_AUTH_MISSING",
        format!("GitHub API returned {status} with no credential"),
        "run `gh auth login`, or set GH_TOKEN",
    )
}

pub(super) fn invalid_secret_ref(secret_ref: &str) -> Refusal {
    cli_refusal(
        "INVALID_NETWORK_REQUEST",
        format!(
            "invalid secret reference {secret_ref:?}: expected \"env:NAME\" or {GITHUB_TOKEN_SECRET_REF:?}"
        ),
        format!("Use a secret reference of the form \"env:NAME\" or {GITHUB_TOKEN_SECRET_REF:?}."),
    )
}

pub(super) fn github_secret_not_found() -> Refusal {
    cli_refusal(
        "SECRET_NOT_FOUND",
        format!("secret {GITHUB_TOKEN_SECRET_REF:?} not found"),
        "run `gh auth login`, or set GH_TOKEN",
    )
}

fn env_secret_not_found(secret_ref: &str, name: &str) -> Refusal {
    cli_refusal(
        "SECRET_NOT_FOUND",
        format!("secret {secret_ref:?} not found"),
        format!("export {name}"),
    )
}

fn env_secret_invalid(name: &str) -> Refusal {
    cli_refusal(
        "SECRET_ERROR",
        format!("environment variable {name} contains invalid control characters"),
        format!("export {name} to a single-line token value without control characters"),
    )
}

fn resolve_github_token_with(
    gh_token: Option<&str>,
    github_token: Option<&str>,
    gh_cli: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if let Some(tok) = gh_token.and_then(clean_token) {
        return Some(tok);
    }
    if let Some(tok) = github_token.and_then(clean_token) {
        return Some(tok);
    }
    gh_cli().and_then(|raw| clean_token(&raw))
}

fn gh_candidates(path_var: Option<&str>) -> Vec<String> {
    gh_candidates_with(SYSTEM_GH_PATHS, path_var)
}

fn gh_candidates_with(system_paths: &[&str], path_var: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |candidate: String| {
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    };
    for path in system_paths {
        push_unique((*path).to_owned());
    }
    if let Some(raw_path) = path_var {
        for dir in env::split_paths(raw_path) {
            if !dir.is_absolute() || is_shim_dir(&dir) {
                continue;
            }
            if let Some(text) = dir.join("gh").to_str() {
                push_unique(text.to_owned());
            }
        }
    }
    out
}

fn is_shim_dir(dir: &Path) -> bool {
    dir.components().any(|c| c.as_os_str() == "shims")
}

fn gh_auth_token_from_candidates(candidates: &[String]) -> Option<String> {
    candidates.iter().find_map(|exe| gh_auth_token(exe))
}

fn gh_auth_token(exe: &str) -> Option<String> {
    let args = vec![
        String::from("auth"),
        String::from("token"),
        String::from("--hostname"),
        String::from("github.com"),
    ];
    let allowed = AllowedCommand::new(exe, args.clone()).ok()?;
    let kind = PowerKind::Process {
        allowed_execs: vec![allowed],
    };
    let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).ok()?;
    let power = ProcessPower::from_grant(grant).ok()?;
    let req = CommandRequest::new(exe, args)
        .with_cwd(PathBuf::from("/"))
        .with_timeout(GH_TOKEN_TIMEOUT);
    let out = power.run_command(&req).ok()?;
    (out.exit_code() == 0).then(|| clean_token(out.stdout()))?
}

fn clean_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty() && !has_header_unsafe_chars(trimmed)).then(|| trimmed.to_owned())
}

fn has_header_unsafe_chars(raw: &str) -> bool {
    raw.contains(['\r', '\n', '\0'])
}

#[cfg(test)]
mod tests {
    use super::{
        GithubTokenCache, gets_github_token, gh_auth_token, gh_auth_token_from_candidates,
        gh_candidates, github_auth_missing, github_secret_not_found, resolve_env_secret_with,
        resolve_github_token_with,
    };
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use telar_core::world::NetworkScheme;
    use telar_scratch::scratch;
    use telar_std::host::PieceId;

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn github_token_precedence_and_anonymous_fallback() {
        let gh_calls = AtomicUsize::new(0);
        let tok = resolve_github_token_with(Some("from-gh-env"), Some("from-github-env"), || {
            gh_calls.fetch_add(1, Ordering::SeqCst);
            Some(String::from("from-cli"))
        });
        assert_eq!(tok.as_deref(), Some("from-gh-env"));
        assert_eq!(gh_calls.load(Ordering::SeqCst), 0);

        let tok = resolve_github_token_with(Some("  "), Some("from-github-env"), || {
            gh_calls.fetch_add(1, Ordering::SeqCst);
            Some(String::from("from-cli"))
        });
        assert_eq!(tok.as_deref(), Some("from-github-env"));
        assert_eq!(gh_calls.load(Ordering::SeqCst), 0);

        let tok = resolve_github_token_with(None, Some(""), || {
            gh_calls.fetch_add(1, Ordering::SeqCst);
            Some(String::from("from-cli\n"))
        });
        assert_eq!(tok.as_deref(), Some("from-cli"));
        assert_eq!(gh_calls.load(Ordering::SeqCst), 1);

        let anon = resolve_github_token_with(None, None, || None);
        assert_eq!(anon, None);
    }

    #[test]
    fn github_token_cache_never_caches_none_and_caches_first_success() {
        let cache = GithubTokenCache::new();
        let calls = AtomicUsize::new(0);
        let miss = cache.get_or_init(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            None
        });
        assert_eq!(miss, None);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let first = cache.get_or_init(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(String::from("cached-tok"))
        });
        let second = cache.get_or_init(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(String::from("other-tok"))
        });
        assert_eq!(first.as_deref(), Some("cached-tok"));
        assert_eq!(second.as_deref(), Some("cached-tok"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn gh_candidates_probe_system_paths_first_and_skip_shims() {
        let candidates = gh_candidates(Some(
            "/Users/dev/.local/share/mise/shims:/opt/shims/bin:/usr/local/bin:/custom/bin",
        ));
        assert_eq!(
            candidates,
            vec![
                String::from("/opt/homebrew/bin/gh"),
                String::from("/usr/local/bin/gh"),
                String::from("/usr/bin/gh"),
                String::from("/custom/bin/gh"),
            ]
        );
    }

    #[test]
    fn gh_candidates_skip_empty_and_relative_path_entries() {
        let candidates = gh_candidates(Some(
            ":/Users/dev/.local/share/mise/shims::.:./bin:relative/dir:/custom/bin:",
        ));
        assert_eq!(
            candidates,
            vec![
                String::from("/opt/homebrew/bin/gh"),
                String::from("/usr/local/bin/gh"),
                String::from("/usr/bin/gh"),
                String::from("/custom/bin/gh"),
            ]
        );
        assert!(candidates.iter().all(|c| Path::new(c).is_absolute()));
    }

    #[test]
    fn gh_auth_token_uses_root_cwd_and_falls_through_failed_candidates() {
        let dir = scratch("gh-auth-token").unwrap();
        let fake_gh = dir.join("gh");
        write_exec(
            &fake_gh,
            "#!/bin/sh\nif [ \"$(pwd)\" = \"/\" ] && [ \"$*\" = \"auth token --hostname github.com\" ]; then printf 'fake_cli_tok\\n'; exit 0; fi\nexit 1\n",
        );
        let tok = gh_auth_token(fake_gh.to_str().unwrap());
        assert_eq!(tok.as_deref(), Some("fake_cli_tok"));

        let failing_gh = dir.join("gh-fail");
        write_exec(&failing_gh, "#!/bin/sh\nexit 1\n");
        assert_eq!(gh_auth_token(failing_gh.to_str().unwrap()), None);

        let missing = dir.join("does-not-exist");
        assert_eq!(gh_auth_token(missing.to_str().unwrap()), None);

        let resolved = gh_auth_token_from_candidates(&[
            missing.to_str().unwrap().to_owned(),
            failing_gh.to_str().unwrap().to_owned(),
            fake_gh.to_str().unwrap().to_owned(),
        ]);
        assert_eq!(resolved.as_deref(), Some("fake_cli_tok"));
    }

    #[test]
    fn github_token_goes_only_to_github_pieces_on_https_api_github_com() {
        let gets = |piece: &PieceId, scheme, authority| gets_github_token(piece, scheme, authority);
        for allowed in [
            "telar.std/observe/github-checks/1",
            "telar.std/observe/github-pull/1",
        ] {
            let piece = PieceId::parse(allowed).unwrap();
            assert!(
                gets(&piece, NetworkScheme::Https, "api.github.com"),
                "{allowed}"
            );
            assert!(
                gets(&piece, NetworkScheme::Https, "API.GITHUB.COM"),
                "{allowed}"
            );
            assert!(
                !gets(&piece, NetworkScheme::Http, "api.github.com"),
                "{allowed}"
            );
            assert!(
                !gets(&piece, NetworkScheme::Https, "api.github.com.evil.test"),
                "{allowed}"
            );
            assert!(
                !gets(&piece, NetworkScheme::Https, "github.com"),
                "{allowed}"
            );
            assert!(
                !gets(&piece, NetworkScheme::Http, "127.0.0.1:8080"),
                "{allowed}"
            );
        }
        for other in [
            "telar.std/action/process/1",
            "telar.std/observe/http-status/1",
            "acme/observe/github-checks/1",
            "acme/observe/github-pull/1",
        ] {
            let piece = PieceId::parse(other).unwrap();
            assert!(
                !gets(&piece, NetworkScheme::Https, "api.github.com"),
                "{other}"
            );
        }
    }

    #[test]
    fn env_secret_resolution_and_refusals_name_their_fix_without_leaking_values() {
        let ok = resolve_env_secret_with("env:MY_API_KEY", |k| {
            (k == "MY_API_KEY").then(|| String::from("  fake-secret-val  "))
        })
        .unwrap();
        assert_eq!(ok, "fake-secret-val");

        let miss = resolve_env_secret_with("env:MY_API_KEY", |_| None).unwrap_err();
        assert_eq!(miss.code(), "SECRET_NOT_FOUND");
        assert_eq!(miss.fix(), "export MY_API_KEY");

        let empty =
            resolve_env_secret_with("env:MY_API_KEY", |_| Some(String::from("   "))).unwrap_err();
        assert_eq!(empty.code(), "SECRET_NOT_FOUND");
        assert_eq!(empty.fix(), "export MY_API_KEY");

        let bad_val = resolve_env_secret_with("env:MY_API_KEY", |_| {
            Some(String::from("FAKE_LEAK_1\r\nInjected: yes"))
        })
        .unwrap_err();
        assert_eq!(bad_val.code(), "SECRET_ERROR");
        assert!(!bad_val.message().contains("FAKE_LEAK_1"));
        assert!(!bad_val.fix().contains("FAKE_LEAK_1"));

        for bad in [
            "github",
            "github:token",
            "github:other",
            "gh_token",
            "keychain:svc",
            "env:",
            "env:1BAD",
        ] {
            let err = resolve_env_secret_with(bad, |_| Some(String::from("x"))).unwrap_err();
            assert_eq!(err.code(), "INVALID_NETWORK_REQUEST", "{bad}");
        }

        let auth = github_auth_missing(404);
        assert_eq!(auth.code(), "GITHUB_AUTH_MISSING");
        assert_eq!(auth.fix(), "run `gh auth login`, or set GH_TOKEN");

        let missing_gh = github_secret_not_found();
        assert_eq!(missing_gh.code(), "SECRET_NOT_FOUND");
        assert_eq!(missing_gh.fix(), "run `gh auth login`, or set GH_TOKEN");
    }
}
