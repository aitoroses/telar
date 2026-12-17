use super::sdk::is_sdk_specifier;
use oxc::allocator::Allocator;
use oxc::ast::ast::{
    Declaration, ImportDeclaration, ImportDeclarationSpecifier, ModuleExportName, Statement,
    StringLiteral,
};
use oxc::parser::Parser;
use oxc::span::SourceType;
use relative_path::RelativePath;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ImportRef {
    pub source: String,
    pub runtime: bool,
}

struct RawImport {
    specifier: String,
    runtime: bool,
}

pub(super) type ValueExports = BTreeSet<String>;

pub(super) struct ModuleInfo {
    pub imports: Vec<ImportRef>,
    pub exports: ValueExports,
}

pub(super) fn imported_module(path: &str, text: &str) -> Result<ModuleInfo, String> {
    if path.starts_with("github:") {
        return Ok(ModuleInfo {
            imports: Vec::new(),
            exports: value_exports(text),
        });
    }
    parse_module(path, text)
}

pub(super) fn parse_module(path: &str, text: &str) -> Result<ModuleInfo, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::ts().with_module(true)).parse();
    if let Some(err) = parsed.diagnostics.first() {
        return Err(format!("CONFIG_IMPORT: {path}: {err}"));
    }
    let mut refs = Vec::new();
    for statement in &parsed.program.body {
        if let Some(raw) = statement_import(statement)? {
            let source = resolve_specifier(path, &raw.specifier)?;
            refs.push(ImportRef {
                source,
                runtime: raw.runtime,
            });
        }
    }
    Ok(ModuleInfo {
        imports: refs,
        exports: collect_exports(&parsed.program.body),
    })
}

pub(super) fn exports_declare(text: &str) -> bool {
    value_exports(text).contains("declare")
}

pub(super) fn value_exports(text: &str) -> ValueExports {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::ts().with_module(true)).parse();
    if !parsed.diagnostics.is_empty() {
        return ValueExports::new();
    }
    collect_exports(&parsed.program.body)
}

fn statement_import(statement: &Statement<'_>) -> Result<Option<RawImport>, String> {
    if let Statement::ImportDeclaration(import) = statement {
        Ok(Some(read_import(import)?))
    } else if let Statement::ExportFromDeclaration(export) = statement {
        let runtime = !export.export_kind.is_type()
            && (export.specifiers.is_empty()
                || export.specifiers.iter().any(|s| !s.export_kind.is_type()));
        Ok(Some(RawImport {
            specifier: source_str(&export.source)?,
            runtime,
        }))
    } else if let Statement::ExportAllDeclaration(export) = statement {
        let runtime = !export.export_kind.is_type();
        Ok(Some(RawImport {
            specifier: source_str(&export.source)?,
            runtime,
        }))
    } else {
        Ok(None)
    }
}

fn read_import(import: &ImportDeclaration<'_>) -> Result<RawImport, String> {
    let has_value_specifier = import.specifiers.as_ref().is_none_or(|specifiers| {
        specifiers.is_empty() || specifiers.iter().any(|specifier| {
            !matches!(
                specifier,
                ImportDeclarationSpecifier::ImportSpecifier(named) if named.import_kind.is_type()
            )
        })
    });
    let runtime = !import.import_kind.is_type() && has_value_specifier;
    Ok(RawImport {
        specifier: source_str(&import.source)?,
        runtime,
    })
}

fn source_str(literal: &StringLiteral<'_>) -> Result<String, String> {
    literal
        .value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| String::from("import path is not valid UTF-8"))
}

fn resolve_specifier(base: &str, specifier: &str) -> Result<String, String> {
    if specifier.starts_with("github:") || is_sdk_specifier(specifier) {
        return Ok(specifier.to_owned());
    }
    if !specifier.starts_with("./") && !specifier.starts_with("../") {
        return Err(format!(
            "CONFIG_IMPORT: {base} imports unsupported source {specifier:?}"
        ));
    }
    let clean_base = base.strip_prefix("./").unwrap_or(base);
    let parent = RelativePath::new(clean_base)
        .parent()
        .unwrap_or_else(|| RelativePath::new(""));
    let joined = parent.join_normalized(specifier).to_string();
    if joined.starts_with("../") {
        Ok(joined)
    } else {
        Ok(format!("./{joined}"))
    }
}

fn collect_exports(body: &[Statement<'_>]) -> ValueExports {
    let mut names = ValueExports::new();
    for statement in body {
        if let Statement::ExportDeclaration(export) = statement
            && !export.export_kind().is_type()
        {
            declaration_names(&export.declaration, &mut names);
        }
        let specs = if let Statement::ExportNamedDeclaration(export) = statement
            && !export.export_kind.is_type()
        {
            &export.specifiers
        } else if let Statement::ExportFromDeclaration(export) = statement
            && !export.export_kind.is_type()
        {
            &export.specifiers
        } else {
            continue;
        };
        names.extend(
            specs
                .iter()
                .filter(|spec| !spec.export_kind.is_type())
                .filter_map(|spec| export_name(&spec.exported))
                .map(str::to_owned),
        );
    }
    names
}

fn export_name<'a>(name: &'a ModuleExportName<'a>) -> Option<&'a str> {
    match name {
        ModuleExportName::IdentifierName(id) => Some(id.name.as_str()),
        ModuleExportName::IdentifierReference(id) => Some(id.name.as_str()),
        ModuleExportName::StringLiteral(lit) => lit.value.as_str(),
    }
}

fn declaration_names(decl: &Declaration<'_>, names: &mut ValueExports) {
    match decl {
        Declaration::VariableDeclaration(vars) => {
            for binding in &vars.declarations {
                names.extend(
                    binding
                        .id
                        .get_binding_identifiers()
                        .into_iter()
                        .map(|id| id.name.to_string()),
                );
            }
        }
        Declaration::FunctionDeclaration(func) => {
            names.extend(func.id.iter().map(|id| id.name.to_string()));
        }
        Declaration::ClassDeclaration(class) => {
            names.extend(class.id.iter().map(|id| id.name.to_string()));
        }
        Declaration::TSTypeAliasDeclaration(_)
        | Declaration::TSInterfaceDeclaration(_)
        | Declaration::TSEnumDeclaration(_)
        | Declaration::TSExternalModuleDeclaration(_)
        | Declaration::TSNamespaceDeclaration(_)
        | Declaration::TSGlobalDeclaration(_)
        | Declaration::TSImportEqualsDeclaration(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{imported_module, parse_module, value_exports};

    #[test]
    fn imports_and_named_values_come_from_the_same_module() {
        let text = r#"
            export type { OnlyType } from "./types.ts";
            export { original as declare, type OtherType } from "./runtime.ts";
            export { local as "quoted", type LocalType };
            export const { a: [first = 1, ...tail], ...rest } = value, local = 2;
            export class C {}
            export function f() {}
            export interface NotAValue {}
            export default local;
        "#;
        let info = parse_module("./team.ts", text).unwrap();
        let refs: Vec<_> = info
            .imports
            .iter()
            .map(|item| (item.source.as_str(), item.runtime))
            .collect();
        assert_eq!(refs, [("./types.ts", false), ("./runtime.ts", true)]);
        let names: Vec<_> = info.exports.iter().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "C", "declare", "f", "first", "local", "quoted", "rest", "tail"
            ]
        );
        assert_eq!(info.exports, value_exports(text));
    }

    #[test]
    fn a_release_is_opaque_but_its_value_exports_are_visible() {
        let text = r#"import "external"; export const declare = 1;"#;
        let info = imported_module("github:org/repo@v1", text).unwrap();
        assert_eq!(info.imports, []);
        assert!(info.exports.contains("declare"));
        assert!(imported_module("./team.ts", text).is_err());
        assert_eq!(
            value_exports("export const declare = ;"),
            super::ValueExports::new()
        );
        assert!(!value_exports("export type { declare };").contains("declare"));
    }
}
