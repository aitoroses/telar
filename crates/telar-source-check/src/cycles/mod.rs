use std::collections::{BTreeMap, BTreeSet};

use ra_ap_rustc_lexer::TokenKind;

use crate::{Token, name, significant};

pub const A4: &str = "in an import cycle of its crate (structural, A4). Pressure: these files reach each other through their imports. Question: which type or module would let one of them stop knowing the others? Ideal: docs/structure.md#a4";

type ModPath = Vec<String>;
type Modules<'a> = BTreeMap<ModPath, (&'a str, &'a str)>;

#[must_use]
pub fn import_cycles(files: &[(String, String)]) -> Vec<String> {
    let mut crates: BTreeMap<&str, Modules<'_>> = BTreeMap::new();
    for (path, source) in files {
        if let Some((krate, module)) = locate(path) {
            crates
                .entry(krate)
                .or_default()
                .entry(module)
                .or_insert((path.as_str(), source.as_str()));
        }
    }
    let mut members: Vec<String> = crates
        .values()
        .flat_map(|modules| cyclic(&edges(modules)))
        .collect();
    members.sort();
    members
}

fn locate(path: &str) -> Option<(&str, ModPath)> {
    let rest = path.strip_prefix("crates/")?;
    let (krate, inside) = rest.split_once("/src/")?;
    let stem = inside.strip_suffix(".rs")?;
    if stem.starts_with("bin/") {
        return None;
    }
    let mut module: ModPath = stem.split('/').map(ToOwned::to_owned).collect();
    if module.last().is_some_and(|last| last == "mod") {
        module.pop();
    }
    if module == ["lib"] || module == ["main"] {
        module.clear();
    }
    Some((krate, module))
}

fn edges<'a>(modules: &Modules<'a>) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut graph: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (module, (file, source)) in modules {
        let targets = graph.entry(file).or_default();
        for (scope, path) in uses(&significant(source)) {
            let here: ModPath = module.iter().chain(&scope).cloned().collect();
            if let Some(target) = resolve(modules, &here, &path)
                && target != *file
            {
                targets.insert(target);
            }
        }
    }
    graph
}

fn resolve<'a>(modules: &Modules<'a>, here: &[String], path: &[String]) -> Option<&'a str> {
    let (first, mut tail) = path.split_first()?;
    let mut absolute: ModPath = match first.as_str() {
        "crate" => Vec::new(),
        "self" | "super" => here.to_vec(),
        _ => here.iter().chain([first]).cloned().collect(),
    };
    if first == "super" {
        absolute.pop()?;
    }
    while let Some((_, after)) = tail.split_first().filter(|(head, _)| *head == "super") {
        absolute.pop()?;
        tail = after;
    }
    if !matches!(first.as_str(), "crate" | "self" | "super") && !modules.contains_key(&absolute) {
        return None;
    }
    absolute.extend(tail.iter().cloned());
    (0..=absolute.len())
        .rev()
        .find_map(|len| modules.get(absolute.get(..len)?).map(|(file, _)| *file))
}

fn uses(tokens: &[Token<'_>]) -> Vec<(ModPath, ModPath)> {
    let mut found = Vec::new();
    let mut scope: Vec<(String, usize)> = Vec::new();
    let mut depth = 0_usize;
    let mut index = 0_usize;
    while let Some(&(kind, text, _)) = tokens.get(index) {
        index = index.saturating_add(1);
        match (kind, name(kind, text)) {
            (TokenKind::OpenBrace, _) => depth = depth.saturating_add(1),
            (TokenKind::CloseBrace, _) => {
                if scope.last().is_some_and(|(_, open)| *open == depth) {
                    scope.pop();
                }
                depth = depth.saturating_sub(1);
            }
            (_, Some("mod")) => {
                if let Some(inline) = inline_module(tokens.get(index..).unwrap_or_default()) {
                    scope.push((inline.to_owned(), depth.saturating_add(1)));
                }
            }
            (_, Some("use")) if !reexport(tokens, index.saturating_sub(1)) => {
                let end = statement_end(tokens, index);
                let names: ModPath = scope.iter().map(|(module, _)| module.clone()).collect();
                for path in use_tree(tokens.get(index..end).unwrap_or_default(), &[]) {
                    found.push((names.clone(), path));
                }
                index = end;
            }
            _ => {}
        }
    }
    found
}

fn reexport(tokens: &[Token<'_>], use_at: usize) -> bool {
    let before = |at: usize| {
        at.checked_sub(1).and_then(|at| {
            tokens
                .get(at)
                .map(|&(kind, text, _)| (at, kind, name(kind, text)))
        })
    };
    match before(use_at) {
        Some((_, _, Some("pub"))) => true,
        Some((close, TokenKind::CloseParen, _)) => (0..close)
            .rev()
            .find(|&at| {
                tokens
                    .get(at)
                    .is_some_and(|(kind, _, _)| *kind == TokenKind::OpenParen)
            })
            .and_then(before)
            .is_some_and(|(_, _, word)| word == Some("pub")),
        _ => false,
    }
}

fn inline_module<'a>(after: &[Token<'a>]) -> Option<&'a str> {
    let [(ident, text, _), (TokenKind::OpenBrace, _, _), ..] = after else {
        return None;
    };
    name(*ident, text)
}

fn statement_end(tokens: &[Token<'_>], from: usize) -> usize {
    (from..tokens.len())
        .find(|&at| {
            tokens
                .get(at)
                .is_some_and(|(kind, _, _)| *kind == TokenKind::Semi)
        })
        .unwrap_or(tokens.len())
}

fn use_tree(tokens: &[Token<'_>], prefix: &[String]) -> Vec<ModPath> {
    let mut path = prefix.to_vec();
    let mut index = 0_usize;
    while let Some(&(kind, text, _)) = tokens.get(index) {
        index = index.saturating_add(1);
        match (kind, name(kind, text)) {
            (TokenKind::OpenBrace, _) => {
                return group(tokens.get(index..).unwrap_or_default(), &path);
            }
            (_, Some("as")) => break,
            (_, Some("self")) if !path.is_empty() => {}
            (_, Some(segment)) => path.push(segment.to_owned()),
            _ => {}
        }
    }
    if path.is_empty() {
        Vec::new()
    } else {
        vec![path]
    }
}

fn group(tokens: &[Token<'_>], prefix: &[String]) -> Vec<ModPath> {
    let mut paths = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0_usize;
    for (at, (kind, _, _)) in tokens.iter().enumerate() {
        let closes = *kind == TokenKind::CloseBrace;
        if depth == 0 && (closes || *kind == TokenKind::Comma) {
            paths.extend(use_tree(tokens.get(start..at).unwrap_or_default(), prefix));
            if closes {
                return paths;
            }
            start = at.saturating_add(1);
        } else if *kind == TokenKind::OpenBrace {
            depth = depth.saturating_add(1);
        } else if closes {
            depth = depth.saturating_sub(1);
        }
    }
    paths
}

fn cyclic(graph: &BTreeMap<&str, BTreeSet<&str>>) -> Vec<String> {
    let reach: BTreeMap<&str, BTreeSet<&str>> = graph
        .keys()
        .map(|&start| (start, reachable(graph, start)))
        .collect();
    reach
        .iter()
        .filter(|(file, from)| {
            from.iter().any(|other| {
                other != *file && reach.get(other).is_some_and(|back| back.contains(*file))
            })
        })
        .map(|(file, _)| format!("{file}: {A4}"))
        .collect()
}

fn reachable<'a>(
    graph: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    start: &'a str,
) -> BTreeSet<&'a str> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![start];
    while let Some(file) = todo.pop() {
        for &next in graph.get(file).into_iter().flatten() {
            if seen.insert(next) {
                todo.push(next);
            }
        }
    }
    seen
}
