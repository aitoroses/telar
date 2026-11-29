use super::grant_for_path;
use super::installation::CONFIG;
use oxc::allocator::Allocator;
use oxc::ast::ast::{Expression, ImportDeclaration, ImportDeclarationSpecifier, Statement};
use oxc::parser::Parser;
use oxc::span::SourceType;
use relative_path::RelativePath;
use std::collections::{BTreeMap, BTreeSet};

struct Import {
    source: String,
    bindings: Vec<String>,
    runtime: bool,
}

struct ParsedImports {
    imports: Vec<Import>,
    binding: Option<String>,
}

pub(super) fn installation_source(config: &str) -> Result<String, String> {
    let ParsedImports { imports, binding } = analyze(config)?;
    let mut runtime = imports.iter().filter(|import| import.runtime);
    let installation = if let Some(binding) = binding {
        let matching = runtime
            .clone()
            .find(|import| import.bindings.contains(&binding));
        matching.or_else(|| only_import(&mut runtime))
    } else {
        only_import(&mut runtime)
    };
    installation
        .map(|import| import.source.clone())
        .filter(|source| is_relative(source) || source.starts_with("github:"))
        .ok_or_else(|| {
            String::from(
                "import the installation and use its config function in the default export",
            )
        })
}

fn only_import<'a>(imports: &mut impl Iterator<Item = &'a Import>) -> Option<&'a Import> {
    imports.next().filter(|_| imports.next().is_none())
}

pub(super) fn read_dependencies(
    config: &str,
    installation: &str,
) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    let mut seen = BTreeSet::from([String::from(CONFIG)]);
    let mut pending = dependencies(CONFIG, config, installation)?;
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let (files_power, relative) = grant_for_path(&path)?;
        let text = files_power
            .read_to_string(&relative)
            .map_err(|err| format!("CONFIG_IMPORT: {path}: {err}"))?;
        pending.extend(dependencies(&path, &text, installation)?);
        files.insert(path, text);
    }
    Ok(files)
}

fn dependencies(path: &str, text: &str, installation: &str) -> Result<Vec<String>, String> {
    let ParsedImports { imports, .. } =
        analyze(text).map_err(|err| format!("CONFIG_IMPORT: {path}: {err}"))?;
    let base = RelativePath::new(path)
        .parent()
        .unwrap_or_else(|| RelativePath::new(""));
    imports
        .into_iter()
        .filter(|import| path != CONFIG || import.source != installation)
        .map(|import| {
            if !is_relative(&import.source) {
                return Err(format!(
                    "CONFIG_IMPORT: {path} imports unsupported source {:?}",
                    import.source
                ));
            }
            Ok(base.join_normalized(&import.source).to_string())
        })
        .collect()
}

fn is_relative(source: &str) -> bool {
    source.starts_with("./") || source.starts_with("../")
}

fn analyze(text: &str) -> Result<ParsedImports, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::ts().with_module(true)).parse();
    if let Some(err) = parsed.diagnostics.first() {
        return Err(err.to_string());
    }
    let mut binding = None;
    let mut imports = Vec::new();
    for statement in &parsed.program.body {
        if let Statement::ImportDeclaration(import) = statement {
            imports.push(read_import(import)?);
        } else if let Statement::ExportDefaultDeclaration(export) = statement {
            binding = export.declaration.as_expression().and_then(config_binding);
        } else if let Some(source) = export_from(statement) {
            imports.push(Import {
                source,
                bindings: Vec::new(),
                runtime: false,
            });
        }
    }
    Ok(ParsedImports { imports, binding })
}

fn read_import(import: &ImportDeclaration<'_>) -> Result<Import, String> {
    let bindings = import.specifiers.iter().flatten()
        .filter(|specifier| !matches!(specifier, ImportDeclarationSpecifier::ImportSpecifier(specifier) if specifier.import_kind.is_type()))
        .map(|specifier| specifier.local().name.as_str().to_owned())
        .collect::<Vec<_>>();
    let runtime = !import.import_kind.is_type()
        && (import
            .specifiers
            .as_ref()
            .is_none_or(|specifiers| specifiers.is_empty())
            || !bindings.is_empty());
    let source = import
        .source
        .value
        .as_str()
        .ok_or_else(|| String::from("import path is not valid UTF-8"))?;
    Ok(Import {
        source: source.to_owned(),
        bindings,
        runtime,
    })
}

fn export_from(statement: &Statement<'_>) -> Option<String> {
    let source = if let Statement::ExportFromDeclaration(export) = statement {
        Some(&export.source)
    } else if let Statement::ExportAllDeclaration(export) = statement {
        Some(&export.source)
    } else {
        None
    };
    source
        .and_then(|source| source.value.as_str())
        .map(str::to_owned)
}

fn config_binding(expr: &Expression<'_>) -> Option<String> {
    let Expression::CallExpression(call) = expr.get_inner_expression() else {
        return None;
    };
    let callee = call.callee.get_inner_expression();
    let target = if let Expression::StaticMemberExpression(member) = callee {
        if member.property.name.as_str() != "config" {
            return None;
        }
        member.object.get_inner_expression()
    } else {
        callee
    };
    if let Expression::Identifier(ident) = target {
        Some(ident.name.as_str().to_owned())
    } else {
        None
    }
}
