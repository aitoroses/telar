use std::collections::BTreeMap;

pub const FILE_SIZE_LIMIT: usize = 1_000;
pub const FILE_SIZE_BASELINE: &str = "rules/file-size-baseline.json";

#[must_use]
pub fn is_checked_source(path: &str) -> bool {
    matches!(
        path.rsplit_once('.'),
        Some((_, "rs" | "ts" | "mts" | "mjs" | "sh"))
    )
}

#[must_use]
pub fn count_lines(source: &str) -> usize {
    source.lines().count()
}

pub fn parse_file_size_baseline(raw: &str) -> Result<BTreeMap<String, usize>, String> {
    let baseline: BTreeMap<String, usize> =
        serde_json::from_str(raw).map_err(|err| format!("{FILE_SIZE_BASELINE}: {err}"))?;
    for (path, &limit) in &baseline {
        if limit <= FILE_SIZE_LIMIT {
            return Err(format!(
                "{FILE_SIZE_BASELINE}: {path} ceiling {limit} must exceed limit {FILE_SIZE_LIMIT}"
            ));
        }
    }
    Ok(baseline)
}

#[must_use]
pub fn file_size_breaks(
    counts: &BTreeMap<String, usize>,
    baseline: &BTreeMap<String, usize>,
) -> Vec<String> {
    let mut found = Vec::new();
    for (path, &lines) in counts {
        if lines <= FILE_SIZE_LIMIT {
            continue;
        }
        match baseline.get(path) {
            Some(&ceiling) if lines <= ceiling => {}
            Some(&ceiling) => found.push(format!(
                "{path}: {lines} lines exceeds grandfathered ceiling {ceiling} (limit {FILE_SIZE_LIMIT}); split into focused modules"
            )),
            None => found.push(format!(
                "{path}: {lines} lines exceeds limit {FILE_SIZE_LIMIT}; split into focused modules"
            )),
        }
    }
    for (path, &ceiling) in baseline {
        match counts.get(path).copied() {
            None => found.push(format!(
                "{FILE_SIZE_BASELINE}: stale entry {path} (missing or unchecked); remove it"
            )),
            Some(lines) if lines <= FILE_SIZE_LIMIT => found.push(format!(
                "{FILE_SIZE_BASELINE}: stale entry {path} ({lines} lines <= {FILE_SIZE_LIMIT}); remove it"
            )),
            Some(lines) if lines < ceiling => found.push(format!(
                "{FILE_SIZE_BASELINE}: {path} shrank from {ceiling} to {lines}; lower its ceiling"
            )),
            Some(_) => {}
        }
    }
    found
}

#[must_use]
pub fn file_size_ratchet_breaks(
    before: &BTreeMap<String, usize>,
    after: &BTreeMap<String, usize>,
    base_label: &str,
) -> Vec<String> {
    let mut found = Vec::new();
    for (path, &ceiling) in after {
        match before.get(path) {
            None => found.push(format!(
                "{FILE_SIZE_BASELINE}: {path} was not grandfathered at {base_label}; baseline only shrinks"
            )),
            Some(&prev) if ceiling > prev => found.push(format!(
                "{FILE_SIZE_BASELINE}: {path} ceiling grew from {prev} to {ceiling} since {base_label}; baseline only shrinks"
            )),
            Some(_) => {}
        }
    }
    found
}
