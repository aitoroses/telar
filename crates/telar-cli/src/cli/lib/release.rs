use super::grant_for_path;
use std::env;
use std::path::{Path, PathBuf};
use telar_core::protocol::sha256_hex;
use telar_core::world::{AllowedOrigin, GrantIssuer, HttpMethod, NetworkScheme, PowerKind};
use telar_powers::files::{FilesError, FilesPower};
use telar_powers::network::NetworkPower;

const MODULE: &str = "installation.mjs";
const TYPES: &str = "installation.d.mts";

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

    pub(super) fn module(&self) -> Result<Vec<u8>, String> {
        self.asset(MODULE).map(|(text, _)| text.into_bytes())
    }

    pub(super) fn declarations(&self) -> Result<(String, PathBuf), String> {
        self.asset(TYPES)
    }

    fn asset(&self, asset: &str) -> Result<(String, PathBuf), String> {
        let (files, relative) = self.cache_path(asset)?;
        let path = files.root().join(&relative);
        match files.read_to_string(&relative) {
            Ok(contents) => return Ok((contents, path)),
            Err(FilesError::NotFound { .. }) => {}
            Err(error) => return Err(error.to_string()),
        }
        let prefix = format!(
            "/{}/{}/releases/download/{}/",
            self.owner, self.repo, self.tag
        );
        let url = format!("https://github.com{prefix}{asset}");
        let origin = AllowedOrigin::new(
            NetworkScheme::Https,
            "github.com",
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
        let contents = network
            .get_text(&url)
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

    fn cache_path(&self, asset: &str) -> Result<(FilesPower, String), String> {
        telar_cache(&["releases", &sha256_hex(self.source), asset])
    }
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
    use super::GitHubRelease;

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
}
