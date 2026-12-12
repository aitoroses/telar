mod file_size;

pub use file_size::{
    FILE_SIZE_BASELINE, FILE_SIZE_LIMIT, count_lines, file_size_breaks, file_size_ratchet_breaks,
    is_checked_source, parse_file_size_baseline,
};
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, strip_shebang, tokenize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Comment {
    pub line: usize,
}

#[must_use]
pub fn rust_comments(source: &str) -> Vec<Comment> {
    let start = strip_shebang(source).unwrap_or(0);
    let mut line = source
        .get(..start)
        .map_or(1, |shebang| shebang.matches('\n').count().saturating_add(1));
    let mut rest = source.get(start..).unwrap_or_default();
    let mut found = Vec::new();
    for token in tokenize(rest, FrontmatterAllowed::No) {
        let len = usize::try_from(token.len).unwrap_or(usize::MAX);
        let (text, after) = rest.split_at_checked(len).unwrap_or((rest, ""));
        if matches!(
            token.kind,
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            found.push(Comment { line });
        }
        line = line.saturating_add(text.matches('\n').count());
        rest = after;
    }
    found
}

pub(crate) type Token<'a> = (TokenKind, &'a str, usize);

pub(crate) fn significant(source: &str) -> Vec<Token<'_>> {
    let start = strip_shebang(source).unwrap_or(0);
    let mut line = source
        .get(..start)
        .map_or(1, |shebang| shebang.matches('\n').count().saturating_add(1));
    let mut rest = source.get(start..).unwrap_or_default();
    let mut tokens = Vec::new();
    for token in tokenize(rest, FrontmatterAllowed::No) {
        let len = usize::try_from(token.len).unwrap_or(usize::MAX);
        let (text, after) = rest.split_at_checked(len).unwrap_or((rest, ""));
        if !matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            tokens.push((token.kind, text, line));
        }
        line = line.saturating_add(text.matches('\n').count());
        rest = after;
    }
    tokens
}

pub(crate) fn name(kind: TokenKind, text: &str) -> Option<&str> {
    matches!(kind, TokenKind::Ident | TokenKind::RawIdent)
        .then(|| text.strip_prefix("r#").unwrap_or(text))
}

fn unquoted(text: &str) -> &str {
    text.trim_start_matches(['r', 'b', 'c'])
        .trim_matches('#')
        .trim_matches('"')
}

#[must_use]
pub fn temp_dirs(source: &str) -> Vec<(usize, String)> {
    let tokens = significant(source);
    let mut found = Vec::new();
    for (at, &(kind, text, line)) in tokens.iter().enumerate() {
        match name(kind, text) {
            Some("temp_dir") => found.push((line, "temp_dir".to_owned())),
            Some("var" | "var_os") => {
                let opened = tokens
                    .get(at.saturating_add(1))
                    .is_some_and(|&(kind, ..)| kind == TokenKind::OpenParen);
                let read = tokens
                    .get(at.saturating_add(2))
                    .and_then(|&(kind, text, _)| {
                        matches!(kind, TokenKind::Literal { .. }).then(|| unquoted(text))
                    });
                if let Some(root @ ("TMPDIR" | "TMP" | "TEMP")) = read.filter(|_| opened) {
                    found.push((line, format!("reads {root}")));
                }
            }
            Some(_) | None => {}
        }
    }
    found
}

#[must_use]
pub fn shell_comments(source: &str) -> Vec<Comment> {
    let (body, line) = source.strip_prefix("#!").map_or((source, 1), |rest| {
        (rest.split_once('\n').map_or("", |(_, body)| body), 2)
    });
    let mut shell = Shell {
        line,
        quote: None,
        at: At::WordStart,
        found: Vec::new(),
    };
    body.chars().for_each(|c| shell.step(c));
    shell.found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    WordStart,
    MidWord,
    Escaped,
    Comment,
}

#[derive(Debug)]
struct Shell {
    line: usize,
    quote: Option<char>,
    at: At,
    found: Vec<Comment>,
}

impl Shell {
    fn step(&mut self, c: char) {
        if c == '\n' {
            self.line = self.line.saturating_add(1);
            self.at = if self.quote.is_none() {
                At::WordStart
            } else {
                At::MidWord
            };
            return;
        }
        match self.at {
            At::Comment => {}
            At::Escaped => self.at = At::MidWord,
            At::WordStart | At::MidWord => self.quoting(c),
        }
    }

    fn quoting(&mut self, c: char) {
        match (self.quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => self.quote = None,
            (Some('"') | None, '\\') => self.at = At::Escaped,
            (None, '\'' | '"') => self.quote = Some(c),
            (None, '#') if self.at == At::WordStart => {
                self.at = At::Comment;
                self.found.push(Comment { line: self.line });
            }
            (Some(_) | None, _) => {}
        }
        if matches!(self.at, At::WordStart | At::MidWord) {
            let boundary = c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')');
            self.at = if self.quote.is_none() && boundary {
                At::WordStart
            } else {
                At::MidWord
            };
        }
    }
}

const POLICY: &str = "[workspace.metadata.dependencies]";

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn listed(lists: &Value, kind: &str, package: &str) -> bool {
    lists
        .get(kind)
        .and_then(Value::as_array)
        .is_some_and(|names| names.iter().any(|name| name.as_str() == Some(package)))
}

fn breaks_of(package: &Value, lists: &Value, manifest: &str) -> Vec<String> {
    let name = text(package, "name");
    let used = package.get("dependencies").and_then(Value::as_array);
    used.into_iter()
        .flatten()
        .filter_map(|dependency| {
            let kind = dependency.get("kind").and_then(Value::as_str).unwrap_or("normal");
            let real = text(dependency, "name");
            if listed(lists, kind, real) {
                return None;
            }
            let alias = dependency.get("rename").and_then(Value::as_str);
            let target = dependency.get("target").and_then(Value::as_str);
            let alias = alias.map_or_else(String::new, |alias| format!(" (as {alias})"));
            let target = target.map_or_else(String::new, |target| format!(" (for {target})"));
            Some(format!(
                "{manifest}: {name} has the {kind} dependency {real}{alias}{target}, which {POLICY} does not allow"
            ))
        })
        .collect()
}

#[must_use]
pub fn dependency_breaks(metadata: &Value) -> (usize, Vec<String>) {
    let root = format!("{}/", text(metadata, "workspace_root"));
    let policy = metadata
        .get("metadata")
        .and_then(|data| data.get("dependencies"));
    let members = metadata.get("workspace_members").and_then(Value::as_array);
    let packages = metadata.get("packages").and_then(Value::as_array);
    let workspace: Vec<&Value> = packages
        .into_iter()
        .flatten()
        .filter(|package| {
            members.is_some_and(|ids| package.get("id").is_some_and(|id| ids.contains(id)))
        })
        .collect();
    let mut found = Vec::new();
    for package in &workspace {
        let path = text(package, "manifest_path");
        let manifest = path.strip_prefix(&root).unwrap_or(path);
        let name = text(package, "name");
        match policy
            .and_then(|policy| policy.get(name))
            .filter(|lists| lists.is_object())
        {
            Some(lists) => found.extend(breaks_of(package, lists, manifest)),
            None => found.push(format!("{manifest}: {name} has no entry in {POLICY}")),
        }
    }
    (workspace.len(), found)
}

const SUITE: &str = "suite";
const OTHER_BINARIES: [&str; 1] = ["crates/telar-core/tests/formal/main.rs"];

fn crate_tests<'a>(name: &'a str, tracked: &BTreeSet<&str>) -> Option<(&'a str, &'a str)> {
    name.match_indices("tests/").find_map(|(at, _)| {
        let krate = name.get(..at)?;
        let rest = name.get(at.saturating_add("tests/".len())..)?;
        let manifest = format!("{krate}Cargo.toml");
        (krate.is_empty() || krate.ends_with('/'))
            .then_some(())
            .filter(|()| tracked.contains(manifest.as_str()))
            .map(|()| (krate, rest))
    })
}

fn declares(main: &str, module: &str) -> bool {
    main.lines()
        .filter_map(|line| line.trim().strip_prefix("mod "))
        .any(|declared| declared.strip_suffix(';') == Some(module))
}

fn stray_binary(name: &str, krate: &str, parts: &[&str]) -> Option<String> {
    let suite = format!("{krate}tests/{SUITE}");
    match parts {
        [file] => file.strip_suffix(".rs").map(|module| format!(
            "{name}: a test file is its own binary; move it to {suite}/{file} and declare `mod {module};` in {suite}/main.rs"
        )),
        [dir, "main.rs"] if *dir != SUITE && !OTHER_BINARIES.contains(&name) => Some(format!(
            "{name}: a test directory is its own binary; move its modules to {suite}/ and declare them in {suite}/main.rs"
        )),
        _ => None,
    }
}

fn undeclared(
    name: &str,
    krate: &str,
    parts: &[&str],
    tracked: &BTreeSet<&str>,
    main_of: &impl Fn(&str) -> String,
) -> Option<String> {
    let (dir, module) = match parts {
        [dir, file] if *file != "main.rs" => (*dir, file.strip_suffix(".rs")?),
        [dir, module, "mod.rs"] => (*dir, *module),
        _ => return None,
    };
    let main = format!("{krate}tests/{dir}/main.rs");
    (tracked.contains(main.as_str()) && !declares(&main_of(&main), module)).then(|| {
        format!("{name}: {main} does not declare `mod {module};`, so its tests never run; add it")
    })
}

#[must_use]
pub fn stray_test_binaries(names: &[String], main_of: impl Fn(&str) -> String) -> Vec<String> {
    let tracked: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    names
        .iter()
        .filter_map(|name| {
            let (krate, rest) = crate_tests(name, &tracked)?;
            let parts: Vec<&str> = rest.split('/').collect();
            stray_binary(name, krate, &parts)
                .or_else(|| undeclared(name, krate, &parts, &tracked, &main_of))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Comment, rust_comments, shell_comments, temp_dirs};

    fn lines(source: &str) -> Vec<usize> {
        rust_comments(source)
            .iter()
            .map(|c: &Comment| c.line)
            .collect()
    }

    #[test]
    fn finds_line_doc_and_block_comments_with_their_lines() {
        let source = "fn a() {}\n// one\n/// two\n//! three\n/* four */ fn b() {}\n";
        assert_eq!(lines(source), vec![2, 3, 4, 5]);
    }

    #[test]
    fn a_nested_block_comment_is_one_comment_and_code_after_it_is_code() {
        let source = "/* a /* b */ c */ let s = \"//\";\n";
        assert_eq!(lines(source), vec![1]);
    }

    #[test]
    fn slashes_inside_strings_are_not_comments() {
        let source = concat!(
            "let a = \"http://x\";\n",
            "let b = \"\\\"// still a string\";\n",
            "let c = r#\"\" // \"#;\n",
            "let d = br\"/* x */\";\n",
            "let e = b\"//\";\n",
            "let f = c\"//\";\n",
        );
        assert_eq!(lines(source), Vec::<usize>::new());
    }

    #[test]
    fn characters_and_lifetimes_do_not_hide_or_invent_comments() {
        let source = concat!(
            "let a = '/'; let b = '/';\n",
            "let q = '\"'; // after a quote char\n",
            "fn f<'a>(x: &'a str) -> &'a str { x } // after lifetimes\n",
            "let e = '\\''; let u = '\\u{2f}';\n",
            "let d = 4 / 2;\n",
        );
        assert_eq!(lines(source), vec![2, 3]);
    }

    #[test]
    fn temp_dir_is_found_as_a_name_and_never_inside_a_string_or_a_longer_name() {
        let source = concat!(
            "let a = std::env::temp_dir();\n",
            "let b = \"env::temp_dir()\"; let c = my_temp_dir();\n",
            "use std::env::temp_dir as t;\n",
        );
        let lines: Vec<usize> = temp_dirs(source).iter().map(|(line, _)| *line).collect();
        assert_eq!(lines, vec![1, 3]);
    }

    #[test]
    fn a_raw_temp_dir_and_a_read_of_the_temp_root_are_found_and_setting_it_for_a_child_is_not() {
        let source = concat!(
            "let a = std::env::r#temp_dir();\n",
            "let b = env::var_os(\"TMPDIR\");\n",
            "let c = std::env::var( \"TMP\" );\n",
            "let d = env::var_os(r\"TEMP\");\n",
            "command.env(\"TMPDIR\", dir.join(\"tmp\"));\n",
            "let e = env::var_os(\"HOME\");\n",
        );
        let found = temp_dirs(source);
        let said: Vec<(usize, &str)> = found
            .iter()
            .map(|(line, what)| (*line, what.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                (1, "temp_dir"),
                (2, "reads TMPDIR"),
                (3, "reads TMP"),
                (4, "reads TEMP")
            ]
        );
    }

    #[test]
    fn a_raw_identifier_is_not_a_raw_string() {
        let source = "let r#type = 1; // c\n";
        assert_eq!(lines(source), vec![1]);
    }

    #[test]
    fn a_shebang_is_skipped_by_its_own_rules_and_hides_no_comment() {
        let source =
            "#!/usr/bin/env -S rust-script # note \"\nfn main() {}\n// real Rust comment\n";
        assert_eq!(lines(source), vec![3]);
        let inner_attribute = "#![forbid(unsafe_code)] // c\n";
        assert_eq!(lines(inner_attribute), vec![1]);
        let hidden_attribute = "#! /* real Rust comment */ [forbid(unsafe_code)]\nfn main() {}\n";
        assert_eq!(lines(hidden_attribute), vec![1]);
    }

    fn shell_lines(source: &str) -> Vec<usize> {
        shell_comments(source)
            .iter()
            .map(|c: &Comment| c.line)
            .collect()
    }

    #[test]
    fn shell_comments_are_found_after_the_shebang_and_outside_quotes() {
        let source = concat!(
            "#!/usr/bin/env bash\n",
            "# one\n",
            "x=1 # three\n",
            "[ $# -eq 1 ] || echo \"a # b\" 'c # d' e#f ${#x} \\# \"q\\\" # r\"\n",
            "echo 'multi\n# line'\necho ;# seven\n",
        );
        assert_eq!(shell_lines(source), vec![2, 3, 7]);
    }

    #[test]
    fn a_double_quote_does_not_close_a_single_quoted_shell_string() {
        assert_eq!(shell_lines(": 'a\"'; # real shell comment\n"), vec![1]);
        assert_eq!(shell_lines(": 'a\" # shell string'\n"), Vec::<usize>::new());
    }
}
