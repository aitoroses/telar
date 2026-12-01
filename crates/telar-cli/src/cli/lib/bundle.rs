use super::config_imports::exports_value;
use super::grant_for_path;
use super::refusal::cli_refusal;
use super::release::GitHubRelease;
use serde::Deserialize;
use std::path::Path;
use std::str;
use telar_core::case::Refusal;
use telar_core::protocol::{Sha256Hex, parse_exact_json, validate_json_schema};

const SCHEMA: &str = include_str!("../../../../../docs/design/telar.bundle.v1.schema.json");
const TELAR_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Bundle {
    pub name: String,
    pub telar_version: String,
    pub module: String,
    pub types: String,
}

pub(super) fn is_bundle_source(source: &str) -> bool {
    source.starts_with("github:") || source.ends_with(".telar.json")
}

pub(super) fn read_bundle_in(
    dir: &Path,
    source: &str,
    locked: Option<&Sha256Hex>,
) -> Result<Vec<u8>, Refusal> {
    if let Some(release) = GitHubRelease::parse(source)? {
        return release.bundle(locked);
    }
    let not_found = |message: String| {
        cli_refusal(
            "INSTALLATION_NOT_FOUND",
            format!("{source}: {message}"),
            "Import a bundle that telar build wrote, by a path relative to telar.config.ts.",
        )
    };
    if !source.starts_with("./") && !source.starts_with("../") {
        return Err(not_found(String::from("use a relative path")));
    }
    let raw = dir
        .join(source)
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| not_found(String::from("non-UTF-8 path")))?;
    let (files, path) = grant_for_path(&raw).map_err(not_found)?;
    files
        .read_bytes(&path)
        .map_err(|err| not_found(err.to_string()))
}

pub(super) fn parse_bundle(source: &str, bytes: &[u8]) -> Result<Bundle, Refusal> {
    let invalid = |message: String| {
        cli_refusal(
            "INVALID_BUNDLE",
            format!("{source}: {message}"),
            "Rebuild the bundle with telar build.",
        )
    };
    let text = str::from_utf8(bytes).map_err(|err| invalid(err.to_string()))?;
    let schema = parse_exact_json(SCHEMA).map_err(|err| invalid(err.to_string()))?;
    let document = parse_exact_json(text).map_err(|err| invalid(err.to_string()))?;
    if let Some(error) = validate_json_schema(&schema, &[], &document).first() {
        return Err(invalid(format!("{}: {}", error.path, error.message)));
    }
    let bundle: Bundle = serde_json::from_str(text).map_err(|err| invalid(err.to_string()))?;
    if !exports_value(&bundle.module, &bundle.name) {
        return Err(invalid(format!(
            "its module exports nothing under its name {:?}",
            bundle.name
        )));
    }
    if !runs_on(&bundle.telar_version, TELAR_VERSION) {
        return Err(cli_refusal(
            "TELAR_VERSION",
            format!(
                "{source} was built by telar {}, and this is telar {TELAR_VERSION}",
                bundle.telar_version
            ),
            format!(
                "Install telar {}, or rebuild the bundle with telar {TELAR_VERSION}.",
                bundle.telar_version
            ),
        ));
    }
    Ok(bundle)
}

fn runs_on(built: &str, running: &str) -> bool {
    let (Some(built), Some(running)) = (version(built), version(running)) else {
        return false;
    };
    let line = |v: (u64, u64, u64)| if v.0 == 0 { (v.0, v.1) } else { (v.0, 0) };
    line(built) == line(running) && built <= running
}

fn version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(str::parse::<u64>);
    let parsed = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    parts.next().is_none().then_some(parsed)
}

#[cfg(test)]
mod tests {
    use super::runs_on;

    #[test]
    fn a_bundle_runs_on_the_same_or_a_newer_telar_of_its_line() {
        assert!(runs_on("0.1.0", "0.1.0"));
        assert!(runs_on("0.1.0", "0.1.3"));
        assert!(!runs_on("0.1.3", "0.1.0"));
        assert!(!runs_on("0.1.0", "0.2.0"));
        assert!(runs_on("1.0.0", "1.4.2"));
        assert!(!runs_on("1.5.0", "1.4.2"));
        assert!(!runs_on("1.0.0", "2.0.0"));
        assert!(!runs_on("one", "0.1.0"));
    }
}
