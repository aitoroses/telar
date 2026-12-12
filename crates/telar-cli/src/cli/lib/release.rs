use super::grant_for_path;
use super::home::read_env;
use super::refusal::cli_refusal;
use core::time::Duration;
use std::env;
use std::path::{Path, PathBuf};
use telar_core::case::Refusal;
use telar_core::protocol::sha256_hex;
use telar_core::world::{AllowedOrigin, GrantIssuer, HttpMethod, NetworkScheme, PowerKind};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::network::{HttpRequest, HttpResponse, NetworkPower};
use telar_std::host::TELAR_SEAT_ENV;

const MODULE: &str = "installation.mjs";
const TYPES: &str = "installation.d.mts";
const TEXT_BODY_BYTES: usize = 4 * 1024 * 1024;
const TEXT_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const RELEASE_CACHE_ENV: &str = "TELAR_RELEASE_CACHE";
const UNCACHED: &str = "INSTALLATION_RELEASE_UNCACHED";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CachePolicy {
    ReadWrite,
    ReadOnly,
}

pub(super) struct GitHubRelease<'a> {
    source: &'a str,
    owner: &'a str,
    repo: &'a str,
    tag: &'a str,
}

impl<'a> GitHubRelease<'a> {
    pub(super) fn parse(source: &'a str) -> Result<Option<Self>, String> {
        let Some(raw) = source.strip_prefix("github:") else {
            return Ok(None);
        };
        let invalid =
            || format!("INVALID_INSTALLATION: expected github:owner/repo@tag, got {source:?}");
        let (repository, tag) = raw.rsplit_once('@').ok_or_else(invalid)?;
        let (owner, repo) = repository.split_once('/').ok_or_else(invalid)?;
        if ![owner, repo, tag].into_iter().all(valid_segment) {
            return Err(invalid());
        }
        Ok(Some(Self {
            source,
            owner,
            repo,
            tag,
        }))
    }

    pub(super) fn missing_fix(&self) -> String {
        format!(
            "{owner}/{repo} has no downloadable release {tag} with {MODULE}. Name a published release tag (github:{owner}/{repo}@<tag>), or init from a local copy of {MODULE}.",
            owner = self.owner,
            repo = self.repo,
            tag = self.tag
        )
    }

    pub(super) fn module_with(&self, policy: CachePolicy) -> Result<Vec<u8>, String> {
        self.asset(MODULE, policy)
            .map(|(text, _)| text.into_bytes())
    }

    pub(super) fn declarations(&self) -> Result<(String, PathBuf), String> {
        self.declarations_with(CachePolicy::ReadWrite)
    }

    pub(super) fn declarations_with(
        &self,
        policy: CachePolicy,
    ) -> Result<(String, PathBuf), String> {
        self.asset(TYPES, policy)
    }

    fn asset(&self, asset: &str, policy: CachePolicy) -> Result<(String, PathBuf), String> {
        let seat = read_env(TELAR_SEAT_ENV).is_some();
        let host = read_env(RELEASE_CACHE_ENV).filter(|root| seat && Path::new(root).is_absolute());
        let (files, relative) = self.cache_path(asset, host.as_deref())?;
        let path = files.root().join(&relative);
        match files.read_to_string(&relative) {
            Ok(contents) => return Ok((contents, path)),
            Err(FilesError::NotFound { .. }) => {}
            Err(error) => return Err(error.to_string()),
        }
        if seat {
            return Err(format!(
                "{UNCACHED}: {} ({asset}) is not in the host's release cache",
                self.source
            ));
        }
        if policy == CachePolicy::ReadOnly {
            return Err(format!(
                "{UNCACHED}: {} ({asset}) is not in the local cache",
                self.source
            ));
        }
        let url = format!(
            "https://github.com/{}/{}/releases/download/{}/{asset}",
            self.owner, self.repo, self.tag
        );
        let contents = download_https_text(&url)
            .map_err(|err| format!("INSTALLATION_RELEASE: {url}: {err}"))?;
        if files
            .write_new_string(&relative, &contents)
            .map_err(|err| err.to_string())?
        {
            return Ok((contents, path));
        }
        let contents = files
            .read_to_string(&relative)
            .map_err(|err| err.to_string())?;
        Ok((contents, path))
    }

    fn cache_path(&self, asset: &str, host: Option<&str>) -> Result<(FilesPower, String), String> {
        let entry = [sha256_hex(self.source), asset.to_owned()];
        match host {
            Some(root) => {
                let (files, root) = grant_for_path(root)?;
                cache_entry(files, PathBuf::from(root), &entry)
            }
            None => telar_cache(&["releases", &entry[0], &entry[1]]),
        }
    }
}

pub(super) fn uncached_refusal(message: &str) -> Option<Refusal> {
    let uncached = message.strip_prefix(UNCACHED)?.strip_prefix(": ")?;
    Some(cli_refusal(
        UNCACHED,
        uncached,
        "Run telar check as the host, without TELAR_SEAT, to fetch the release; a seat never fetches one.",
    ))
}

pub(super) fn release_cache_dir() -> Result<PathBuf, String> {
    let (files, relative) = telar_cache(&["releases"])?;
    Ok(files.root().join(relative))
}

fn download_https_text(url: &str) -> Result<String, String> {
    String::from_utf8(download_https(url, TEXT_BODY_BYTES, TEXT_TIMEOUT)?)
        .map_err(|_utf8| String::from("non-UTF-8 response body"))
}

pub(super) fn download_https(
    url: &str,
    max_body_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut current = url.to_owned();
    for _ in 0..5 {
        let resp = fetch_https_once(&current, max_body_bytes, timeout)?;
        if matches!(resp.status(), 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = resp.header("location") else {
                return Err(format!("HTTP {} without Location header", resp.status()));
            };
            loc.clone_into(&mut current);
            continue;
        }
        if !resp.is_success() {
            return Err(format!("HTTP status {}", resp.status()));
        }
        return Ok(resp.body_bytes().to_vec());
    }
    Err(String::from("too many redirects"))
}

fn fetch_https_once(
    url: &str,
    max_body_bytes: usize,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    let (authority, path) = parse_https_url(url)?;
    let prefix = path.split_once('?').map_or(path, |(p, _)| p).to_owned();
    let origin = AllowedOrigin::new(
        NetworkScheme::Https,
        authority,
        vec![HttpMethod::Get],
        vec![prefix],
    )
    .map_err(|err| err.to_string())?;
    let kind = PowerKind::Network {
        allowed_origins: vec![origin],
    };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|err| err.to_string())?;
    let network = NetworkPower::from_grant(grant).map_err(|err| err.to_string())?;
    let req = HttpRequest::new(NetworkScheme::Https, authority, HttpMethod::Get, path)
        .with_timeout(timeout)
        .with_max_body_bytes(max_body_bytes);
    network.request(&req).map_err(|err| err.to_string())
}

fn parse_https_url(url: &str) -> Result<(&str, &str), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("expected https URL, got {url:?}"))?;
    let (authority, path) = rest.find('/').map_or((rest, "/"), |idx| rest.split_at(idx));
    if authority.is_empty() {
        return Err(format!("missing authority in URL {url:?}"));
    }
    Ok((authority, path))
}

pub(super) fn telar_cache(parts: &[&str]) -> Result<(FilesPower, String), String> {
    let cache = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let cache = match cache {
        Some(path) => path,
        None => env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|home| home.join(".cache"))
            .ok_or_else(|| String::from("set XDG_CACHE_HOME or HOME to an absolute path"))?,
    };
    let cache = cache
        .to_str()
        .ok_or_else(|| String::from("non-UTF-8 cache path"))?;
    let (files, root) = grant_for_path(cache)?;
    cache_entry(files, Path::new(&root).join("telar"), parts)
}

fn cache_entry(
    files: FilesPower,
    base: PathBuf,
    parts: &[impl AsRef<Path>],
) -> Result<(FilesPower, String), String> {
    let relative = parts
        .iter()
        .fold(base, |path, part| path.join(part))
        .to_str()
        .ok_or_else(|| String::from("non-UTF-8 cache path"))?
        .to_owned();
    Ok((files, relative))
}

fn valid_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::{CachePolicy, GitHubRelease};

    #[test]
    fn missing_fix_names_the_repo_and_tag_and_asks_for_a_published_tag() {
        let release = GitHubRelease::parse("github:aitoroses/telar-guild@main")
            .unwrap()
            .unwrap();
        let fix = release.missing_fix();
        assert!(fix.contains("aitoroses/telar-guild"), "{fix}");
        assert!(fix.contains("release main"), "{fix}");
        assert!(fix.contains("Name a published release tag"), "{fix}");
        assert!(!fix.contains("path and working directory"), "{fix}");
    }

    #[test]
    fn read_only_cache_policy_refuses_uncached_release_without_downloading() {
        let release = GitHubRelease::parse("github:nonexistent-owner/nonexistent-repo@v0.0.0-none")
            .unwrap()
            .unwrap();
        let mod_err = release.module_with(CachePolicy::ReadOnly).unwrap_err();
        assert!(
            mod_err.starts_with("INSTALLATION_RELEASE_UNCACHED:"),
            "{mod_err}"
        );
        let decl_err = release
            .declarations_with(CachePolicy::ReadOnly)
            .unwrap_err();
        assert!(
            decl_err.starts_with("INSTALLATION_RELEASE_UNCACHED:"),
            "{decl_err}"
        );
    }
}
