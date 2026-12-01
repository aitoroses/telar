use super::grant_for_path;
use super::refusal::cli_refusal;
use core::fmt::Display;
use serde::Deserialize;
use std::env;
use std::path::{Path, PathBuf};
use std::str;
use telar_core::case::Refusal;
use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
use telar_core::world::{AllowedOrigin, GrantIssuer, HttpMethod, NetworkScheme, PowerKind};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::network::{HttpRequest, HttpResponse, NetworkPower};

const API: &str = "api.github.com";
const ASSET_HOSTS: [&str; 2] = [
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];
const BUNDLE_SUFFIX: &str = ".telar.json";

pub(super) struct GitHubRelease<'a> {
    owner: &'a str,
    repo: &'a str,
    tag: &'a str,
}

#[derive(Debug, Deserialize)]
struct ReleaseDocument {
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct ReleaseAsset {
    name: String,
    url: String,
}

impl<'a> GitHubRelease<'a> {
    pub(super) fn parse(source: &'a str) -> Result<Option<Self>, Refusal> {
        let Some(raw) = source.strip_prefix("github:") else {
            return Ok(None);
        };
        let invalid = || {
            cli_refusal(
                "INVALID_INSTALLATION",
                format!("expected github:owner/repo@tag, got {source:?}"),
                "Name a published release: github:<owner>/<repo>@<tag>.",
            )
        };
        let (repository, tag) = raw.rsplit_once('@').ok_or_else(invalid)?;
        let (owner, repo) = repository.split_once('/').ok_or_else(invalid)?;
        if ![owner, repo, tag].into_iter().all(valid_segment) {
            return Err(invalid());
        }
        Ok(Some(Self { owner, repo, tag }))
    }

    pub(super) fn bundle(&self, locked: Option<&Sha256Hex>) -> Result<Vec<u8>, Refusal> {
        if let Some(hash) = locked
            && let Some(bytes) = cached_bundle(hash)?
        {
            return Ok(bytes);
        }
        let network = self.network().map_err(|err| self.unreachable(err))?;
        let asset = select_bundle(self, &self.release(&network)?)?;
        let bytes = self.download(&network, &asset)?;
        store_bundle(&bytes)?;
        Ok(bytes)
    }

    fn release(&self, network: &NetworkPower) -> Result<ReleaseDocument, Refusal> {
        let path = format!(
            "/repos/{}/{}/releases/tags/{}",
            self.owner, self.repo, self.tag
        );
        let request = api_request(&path).with_header("Accept", "application/vnd.github+json");
        let response = network
            .request(&request)
            .map_err(|err| self.unreachable(err))?;
        if response.status() == 404 {
            return Err(cli_refusal(
                "INSTALLATION_RELEASE",
                format!(
                    "{}/{} has no published release {}",
                    self.owner, self.repo, self.tag
                ),
                format!(
                    "Name a published release tag: github:{}/{}@<tag>.",
                    self.owner, self.repo
                ),
            ));
        }
        let body = success_body(&response).map_err(|err| self.unreachable(err))?;
        serde_json::from_str(&body).map_err(|err| self.unreachable(err))
    }

    fn download(&self, network: &NetworkPower, asset: &ReleaseAsset) -> Result<Vec<u8>, Refusal> {
        let path = asset
            .url
            .strip_prefix(&format!("https://{API}"))
            .filter(|path| path.starts_with(&self.releases_prefix()))
            .ok_or_else(|| self.unreachable(format!("unexpected asset url {:?}", asset.url)))?;
        let request = api_request(path).with_header("Accept", "application/octet-stream");
        let response = network
            .request(&request)
            .map_err(|err| self.unreachable(err))?;
        let hop = next_hop(response.status(), response.header("location"))
            .map_err(|err| self.unreachable(err))?;
        let response = match hop {
            Some(request) => network
                .request(&request)
                .map_err(|err| self.unreachable(err))?,
            None => response,
        };
        hop_body(response.status(), response.body())
            .map(String::into_bytes)
            .map_err(|err| self.unreachable(err))
    }

    fn network(&self) -> Result<NetworkPower, String> {
        let mut origins = vec![
            AllowedOrigin::new(
                NetworkScheme::Https,
                API,
                vec![HttpMethod::Get],
                vec![self.releases_prefix()],
            )
            .map_err(|err| err.to_string())?,
        ];
        for host in ASSET_HOSTS {
            origins.push(
                AllowedOrigin::new(
                    NetworkScheme::Https,
                    host,
                    vec![HttpMethod::Get],
                    vec![String::from("/")],
                )
                .map_err(|err| err.to_string())?,
            );
        }
        let kind = PowerKind::Network {
            allowed_origins: origins,
        };
        let grant = GrantIssuer::new(vec![kind.clone()])
            .issue(kind)
            .map_err(|err| err.to_string())?;
        NetworkPower::from_grant(grant).map_err(|err| err.to_string())
    }

    fn releases_prefix(&self) -> String {
        format!("/repos/{}/{}/releases/", self.owner, self.repo)
    }

    fn unreachable(&self, message: impl Display) -> Refusal {
        cli_refusal(
            "INSTALLATION_RELEASE",
            format!(
                "github:{}/{}@{}: {message}",
                self.owner, self.repo, self.tag
            ),
            "Check the network and that the release is public, then run the command again.",
        )
    }
}

fn select_bundle(
    release: &GitHubRelease<'_>,
    document: &ReleaseDocument,
) -> Result<ReleaseAsset, Refusal> {
    let mut bundles = document
        .assets
        .iter()
        .filter(|asset| asset.name.ends_with(BUNDLE_SUFFIX));
    match (bundles.next(), bundles.next()) {
        (Some(asset), None) => Ok(asset.clone()),
        (first, second) => {
            let names: Vec<&str> = document
                .assets
                .iter()
                .map(|asset| asset.name.as_str())
                .collect();
            let count = if first.is_none() {
                "no"
            } else if second.is_some() {
                "more than one"
            } else {
                "one"
            };
            Err(cli_refusal(
                "INSTALLATION_RELEASE",
                format!(
                    "github:{}/{}@{} has {count} *{BUNDLE_SUFFIX} asset; its assets are [{}]",
                    release.owner,
                    release.repo,
                    release.tag,
                    names.join(", ")
                ),
                "A release carries exactly one bundle that telar build made: attach one <name>.telar.json, or name another release.",
            ))
        }
    }
}

const fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn hop_body(status: u16, body: &str) -> Result<String, String> {
    if is_redirect(status) {
        return Err(String::from("a second redirect is refused"));
    }
    if (200..300).contains(&status) {
        Ok(body.to_owned())
    } else {
        Err(format!("HTTP {status}"))
    }
}

fn next_hop(status: u16, location: Option<&str>) -> Result<Option<HttpRequest>, String> {
    if !is_redirect(status) {
        return Ok(None);
    }
    let location = location.ok_or_else(|| String::from("redirect without a location"))?;
    let (host, path) = asset_redirect(location)
        .ok_or_else(|| format!("refusing to follow a redirect to {location:?}"))?;
    Ok(Some(
        HttpRequest::new(NetworkScheme::Https, host, HttpMethod::Get, path)
            .with_header("User-Agent", "telar"),
    ))
}

fn asset_redirect(location: &str) -> Option<(&str, &str)> {
    let rest = location.strip_prefix("https://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    ASSET_HOSTS.contains(&host).then_some((host, path))
}

fn api_request(path: &str) -> HttpRequest {
    HttpRequest::new(NetworkScheme::Https, API, HttpMethod::Get, path)
        .with_header("User-Agent", "telar")
        .with_header("X-GitHub-Api-Version", "2022-11-28")
}

fn success_body(response: &HttpResponse) -> Result<String, String> {
    if response.is_success() {
        Ok(response.body().to_owned())
    } else {
        Err(format!("HTTP {}", response.status()))
    }
}

fn cached_bundle(hash: &Sha256Hex) -> Result<Option<Vec<u8>>, Refusal> {
    let (files, relative) = bundle_cache(hash.as_str())?;
    match files.read_bytes(&relative) {
        Ok(bytes) if sha256_bytes_hex(&bytes) == hash.as_str() => Ok(Some(bytes)),
        Ok(_) | Err(FilesError::NotFound { .. }) => Ok(None),
        Err(err) => Err(cache_refusal(err.to_string())),
    }
}

fn store_bundle(bytes: &[u8]) -> Result<(), Refusal> {
    let (files, relative) = bundle_cache(&sha256_bytes_hex(bytes))?;
    let text = str::from_utf8(bytes).map_err(|err| cache_refusal(err.to_string()))?;
    files
        .write_new_string(&relative, text)
        .map(drop)
        .map_err(|err| cache_refusal(err.to_string()))
}

fn bundle_cache(hash: &str) -> Result<(FilesPower, String), Refusal> {
    telar_cache(&["installations", &format!("{hash}{BUNDLE_SUFFIX}")]).map_err(cache_refusal)
}

fn cache_refusal(message: String) -> Refusal {
    cli_refusal(
        "INSTALLATION_CACHE",
        message,
        "Check that the telar cache directory (XDG_CACHE_HOME or ~/.cache) is writable.",
    )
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
    let relative = parts
        .iter()
        .fold(Path::new(&root).join("telar"), |path, part| path.join(part))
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
    use super::{
        GitHubRelease, ReleaseAsset, ReleaseDocument, asset_redirect, hop_body, next_hop,
        select_bundle,
    };
    use telar_core::world::HttpMethod;

    fn document(names: &[&str]) -> ReleaseDocument {
        ReleaseDocument {
            assets: names
                .iter()
                .map(|name| ReleaseAsset {
                    name: (*name).to_owned(),
                    url: format!("https://api.github.com/repos/o/r/releases/assets/{name}"),
                })
                .collect(),
        }
    }

    #[test]
    fn a_release_must_carry_exactly_one_bundle() {
        let release = GitHubRelease::parse("github:o/r@v1.0.0").unwrap().unwrap();
        let one = select_bundle(&release, &document(&["guild.telar.json", "notes.txt"])).unwrap();
        assert_eq!(one.name, "guild.telar.json");
        let none = select_bundle(&release, &document(&["telar-sdk-0.1.0.tgz"])).unwrap_err();
        assert_eq!(none.code(), "INSTALLATION_RELEASE");
        assert!(
            none.message().contains("has no *.telar.json asset"),
            "{}",
            none.message()
        );
        assert!(
            none.message().contains("[telar-sdk-0.1.0.tgz]"),
            "{}",
            none.message()
        );
        let two =
            select_bundle(&release, &document(&["a.telar.json", "b.telar.json"])).unwrap_err();
        assert!(two.message().contains("more than one"), "{}", two.message());
        assert!(
            two.message().contains("a.telar.json, b.telar.json"),
            "{}",
            two.message()
        );
    }

    #[test]
    fn only_a_redirect_to_the_asset_host_is_followed() {
        assert_eq!(
            asset_redirect("https://release-assets.githubusercontent.com/x/y?sig=1"),
            Some(("release-assets.githubusercontent.com", "/x/y?sig=1"))
        );
        assert_eq!(asset_redirect("https://evil.example/x"), None);
        assert_eq!(
            asset_redirect("http://release-assets.githubusercontent.com/x"),
            None
        );
        assert_eq!(
            asset_redirect("https://release-assets.githubusercontent.com.evil.example/x"),
            None
        );
    }

    #[test]
    fn the_redirect_hop_is_one_get_to_the_named_host_with_no_credentials() {
        let location = "https://release-assets.githubusercontent.com/asset/1?sig=x";
        let hop = next_hop(302, Some(location)).unwrap().unwrap();
        assert_eq!(hop.authority(), "release-assets.githubusercontent.com");
        assert_eq!(hop.path(), "/asset/1?sig=x");
        assert_eq!(hop.method(), HttpMethod::Get);
        assert_eq!(
            hop.headers(),
            [(String::from("User-Agent"), String::from("telar"))]
        );
        assert!(
            !hop.headers()
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("authorization"))
        );
        assert!(next_hop(200, None).unwrap().is_none());
    }

    #[test]
    fn a_redirect_elsewhere_or_without_a_location_is_refused() {
        for location in [
            "https://evil.example/asset",
            "http://release-assets.githubusercontent.com/asset",
            "https://release-assets.githubusercontent.com.evil.example/asset",
            "https://sub.release-assets.githubusercontent.com/asset",
            "https://api.github.com/repos/o/r/releases/assets/1",
        ] {
            let refused = next_hop(302, Some(location)).err().unwrap();
            assert!(
                refused.contains("refusing to follow"),
                "{location}: {refused}"
            );
        }
        assert!(next_hop(302, None).is_err());
    }

    #[test]
    fn a_second_redirect_is_refused() {
        for status in [301, 302, 303, 307, 308] {
            assert_eq!(
                hop_body(status, "").unwrap_err(),
                "a second redirect is refused"
            );
        }
        assert_eq!(hop_body(200, "{}").unwrap(), "{}");
        assert_eq!(hop_body(404, "").unwrap_err(), "HTTP 404");
    }

    #[test]
    fn a_github_source_names_owner_repo_and_tag() {
        assert!(GitHubRelease::parse("./x.telar.json").unwrap().is_none());
        assert!(GitHubRelease::parse("github:o/r@v1").unwrap().is_some());
        let refused = GitHubRelease::parse("github:o@v1").err().unwrap();
        assert_eq!(refused.code(), "INVALID_INSTALLATION");
    }
}
