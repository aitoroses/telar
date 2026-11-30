use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use ra_ap_rustc_lexer::TokenKind;

use crate::{Token, name, significant};

type ModPath = Vec<String>;
type Modules<'a> = BTreeMap<ModPath, (&'a str, &'a str)>;
type Graph<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

#[derive(Debug, PartialEq, Eq)]
pub struct Cycle {
    pub file: String,
    pub chain: Vec<String>,
}

impl fmt::Display for Cycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: in an import cycle of its crate (structural, A4). Chain: {}. Pressure: these files reach each other through their imports. Question: which type or module would let one of them stop knowing the others? Ideal: docs/structure.md#a4",
            self.file,
            self.chain.join(" -> ")
        )
    }
}

#[must_use]
pub fn import_cycles(files: &[(String, String)]) -> Vec<Cycle> {
    let graph = graph(files);
    graph
        .keys()
        .filter_map(|&file| {
            Some(Cycle {
                file: file.to_owned(),
                chain: shortest_cycle(&graph, file)?
                    .into_iter()
                    .map(|member| inside(member).to_owned())
                    .collect(),
            })
        })
        .collect()
}

fn graph(files: &[(String, String)]) -> Graph<'_> {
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
    crates.values().flat_map(edges).collect()
}

fn inside(path: &str) -> &str {
    path.split_once("/src/").map_or(path, |(_, rest)| rest)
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

fn edges<'a>(modules: &Modules<'a>) -> Graph<'a> {
    let mut graph = Graph::new();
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

fn shortest_cycle<'a>(graph: &Graph<'a>, start: &'a str) -> Option<Vec<&'a str>> {
    let mut parent: BTreeMap<&str, &str> = BTreeMap::new();
    let mut queue = VecDeque::from([start]);
    while let Some(file) = queue.pop_front() {
        for &next in graph.get(file).into_iter().flatten() {
            if next == start {
                return Some(back(&parent, start, file));
            }
            if !parent.contains_key(next) {
                parent.insert(next, file);
                queue.push_back(next);
            }
        }
    }
    None
}

fn back<'a>(parent: &BTreeMap<&'a str, &'a str>, start: &'a str, last: &'a str) -> Vec<&'a str> {
    let mut chain = vec![start, last];
    let mut at = last;
    while let Some(&before) = parent.get(at) {
        chain.push(before);
        at = before;
    }
    chain.reverse();
    chain
}

#[cfg(test)]
mod tests {
    use super::{graph, import_cycles};

    fn owned(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files
            .iter()
            .map(|(path, source)| (format!("crates/{path}"), (*source).to_owned()))
            .collect()
    }

    fn edges(files: &[(&str, &str)]) -> Vec<(String, String)> {
        let files = owned(files);
        let short = |path: &str| path.replacen("crates/", "", 1).replacen("/src/", "/", 1);
        graph(&files)
            .into_iter()
            .flat_map(|(from, to)| to.into_iter().map(move |to| (short(from), short(to))))
            .collect()
    }

    fn edge(from: &str, to: &str) -> (String, String) {
        (from.to_owned(), to.to_owned())
    }

    #[test]
    fn a_crate_path_points_at_the_deepest_module_file() {
        let found = edges(&[
            ("demo/src/lib.rs", "mod a;\nmod b;\n"),
            ("demo/src/a.rs", "use crate::b::Thing;\n"),
            ("demo/src/b.rs", "pub struct Thing;\n"),
        ]);
        assert_eq!(found, [edge("demo/a.rs", "demo/b.rs")]);
    }

    #[test]
    fn self_and_a_child_name_point_at_the_child() {
        let found = edges(&[
            ("demo/src/lib.rs", "mod m;\n"),
            (
                "demo/src/m/mod.rs",
                "mod x;\nmod y;\nuse self::x::One;\nuse y::Two;\nuse std::fmt;\n",
            ),
            ("demo/src/m/x.rs", ""),
            ("demo/src/m/y.rs", ""),
        ]);
        assert_eq!(
            found,
            [
                edge("demo/m/mod.rs", "demo/m/x.rs"),
                edge("demo/m/mod.rs", "demo/m/y.rs"),
            ]
        );
    }

    #[test]
    fn super_repeats_and_a_glob_points_at_the_parent() {
        let found = edges(&[
            ("demo/src/lib.rs", "mod m;\nmod n;\n"),
            ("demo/src/m/mod.rs", "mod x;\nmod y;\n"),
            ("demo/src/m/x.rs", "use super::super::n::Thing;\n"),
            ("demo/src/m/y.rs", "use super::*;\n"),
            ("demo/src/n.rs", ""),
        ]);
        assert_eq!(
            found,
            [
                edge("demo/m/x.rs", "demo/n.rs"),
                edge("demo/m/y.rs", "demo/m/mod.rs"),
            ]
        );
    }

    #[test]
    fn an_inline_module_is_a_scope_until_its_brace_closes() {
        let found = edges(&[
            ("demo/src/lib.rs", "mod a;\nmod b;\nmod c;\n"),
            (
                "demo/src/a.rs",
                "mod inner { use super::super::b::Thing; }\nuse super::c::Other;\n",
            ),
            ("demo/src/b.rs", ""),
            ("demo/src/c.rs", ""),
        ]);
        assert_eq!(
            found,
            [
                edge("demo/a.rs", "demo/b.rs"),
                edge("demo/a.rs", "demo/c.rs")
            ]
        );
    }

    #[test]
    fn a_use_inside_a_function_body_is_an_edge() {
        let found = edges(&[
            ("demo/src/lib.rs", "mod a;\nmod b;\n"),
            (
                "demo/src/a.rs",
                "pub fn run() -> usize { use crate::b::count; count() }\n",
            ),
            ("demo/src/b.rs", "pub fn count() -> usize { 1 }\n"),
        ]);
        assert_eq!(found, [edge("demo/a.rs", "demo/b.rs")]);
    }

    #[test]
    fn a_test_module_using_its_parent_stays_in_the_same_file() {
        let found = edges(&[
            ("demo/src/lib.rs", "mod a;\n"),
            (
                "demo/src/a.rs",
                "pub fn run() {}\n#[cfg(test)]\nmod tests { use super::*; }\n",
            ),
        ]);
        assert_eq!(found, []);
    }

    #[test]
    fn a_reexport_is_surface_not_an_edge() {
        let found = edges(&[
            ("demo/src/lib.rs", "mod m;\n"),
            (
                "demo/src/m/mod.rs",
                "mod lib;\npub use self::lib::One;\npub(crate) use self::lib::Two;\n",
            ),
            ("demo/src/m/lib.rs", "use super::Shared;\n"),
        ]);
        assert_eq!(found, [edge("demo/m/lib.rs", "demo/m/mod.rs")]);
    }

    #[test]
    fn no_edge_crosses_a_crate_even_with_the_same_module_names() {
        let files = [
            ("one/src/lib.rs", "mod a;\nmod b;\n"),
            ("one/src/a.rs", "use crate::b::Thing;\nuse two::b::Other;\n"),
            ("one/src/b.rs", ""),
            ("two/src/lib.rs", "mod a;\nmod b;\n"),
            ("two/src/a.rs", ""),
            ("two/src/b.rs", "use crate::a::Thing;\n"),
        ];
        assert_eq!(
            edges(&files),
            [edge("one/a.rs", "one/b.rs"), edge("two/b.rs", "two/a.rs")]
        );
        assert_eq!(import_cycles(&owned(&files)), []);
    }

    #[test]
    fn each_member_names_its_shortest_chain() {
        let cycles = import_cycles(&owned(&[
            ("demo/src/lib.rs", "mod a;\nmod b;\nmod c;\nmod d;\n"),
            ("demo/src/a.rs", "use crate::b::B;\nuse crate::c::C;\n"),
            ("demo/src/b.rs", "use crate::c::C;\n"),
            ("demo/src/c.rs", "use crate::a::A;\n"),
            ("demo/src/d.rs", "use crate::a::A;\n"),
        ]));
        let chains: Vec<(&str, String)> = cycles
            .iter()
            .map(|cycle| (cycle.file.as_str(), cycle.chain.join(" -> ")))
            .collect();
        assert_eq!(
            chains,
            [
                ("crates/demo/src/a.rs", "a.rs -> c.rs -> a.rs".to_owned()),
                (
                    "crates/demo/src/b.rs",
                    "b.rs -> c.rs -> a.rs -> b.rs".to_owned()
                ),
                ("crates/demo/src/c.rs", "c.rs -> a.rs -> c.rs".to_owned()),
            ]
        );
        assert!(cycles[0].to_string().starts_with(
            "crates/demo/src/a.rs: in an import cycle of its crate (structural, A4). Chain: a.rs -> c.rs -> a.rs. Pressure:"
        ));
    }
}
