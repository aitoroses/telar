use super::sdk::is_sdk_specifier;
use oxc::allocator::Allocator;
use oxc::ast::ast::{
    BindingPattern, Declaration, ImportDeclaration, ImportDeclarationSpecifier, ModuleExportName,
    Statement, StringLiteral,
};
use oxc::parser::Parser;
use oxc::span::SourceType;
use relative_path::RelativePath;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ImportRef {
    pub source: String,
    pub runtime: bool,
}

struct RawImport {
    specifier: String,
    runtime: bool,
}

pub(super) fn parse_imports(path: &str, text: &str) -> Result<Vec<ImportRef>, String> {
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
    Ok(refs)
}

pub(super) fn exports_declare(text: &str) -> bool {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::ts().with_module(true)).parse();
    if !parsed.diagnostics.is_empty() {
        return false;
    }
    parsed.program.body.iter().any(statement_exports_declare)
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

fn statement_exports_declare(statement: &Statement<'_>) -> bool {
    if let Statement::ExportDeclaration(export) = statement {
        return !export.export_kind().is_type() && declaration_binds_declare(&export.declaration);
    }
    if let Statement::ExportNamedDeclaration(export) = statement {
        return !export.export_kind.is_type()
            && export.specifiers.iter().any(|spec| {
                !spec.export_kind.is_type() && export_name(&spec.exported) == Some("declare")
            });
    }
    if let Statement::ExportFromDeclaration(export) = statement {
        return !export.export_kind.is_type()
            && export.specifiers.iter().any(|spec| {
                !spec.export_kind.is_type() && export_name(&spec.exported) == Some("declare")
            });
    }
    false
}

fn export_name<'a>(name: &'a ModuleExportName<'a>) -> Option<&'a str> {
    match name {
        ModuleExportName::IdentifierName(id) => Some(id.name.as_str()),
        ModuleExportName::IdentifierReference(id) => Some(id.name.as_str()),
        ModuleExportName::StringLiteral(lit) => lit.value.as_str(),
    }
}

fn declaration_binds_declare(decl: &Declaration<'_>) -> bool {
    match decl {
        Declaration::VariableDeclaration(vars) => vars
            .declarations
            .iter()
            .any(|d| binding_pattern_binds_declare(&d.id)),
        Declaration::FunctionDeclaration(func) => {
            func.id.as_ref().is_some_and(|id| id.name == "declare")
        }
        Declaration::ClassDeclaration(class) => {
            class.id.as_ref().is_some_and(|id| id.name == "declare")
        }
        Declaration::TSTypeAliasDeclaration(_)
        | Declaration::TSInterfaceDeclaration(_)
        | Declaration::TSEnumDeclaration(_)
        | Declaration::TSExternalModuleDeclaration(_)
        | Declaration::TSNamespaceDeclaration(_)
        | Declaration::TSGlobalDeclaration(_)
        | Declaration::TSImportEqualsDeclaration(_) => false,
    }
}

fn binding_pattern_binds_declare(pattern: &BindingPattern<'_>) -> bool {
    match pattern {
        BindingPattern::BindingIdentifier(id) => id.name == "declare",
        BindingPattern::ObjectPattern(obj) => {
            obj.properties
                .iter()
                .any(|prop| binding_pattern_binds_declare(&prop.value))
                || obj
                    .rest
                    .as_ref()
                    .is_some_and(|rest| binding_pattern_binds_declare(&rest.argument))
        }
        BindingPattern::ArrayPattern(arr) => {
            arr.elements
                .iter()
                .flatten()
                .any(binding_pattern_binds_declare)
                || arr
                    .rest
                    .as_ref()
                    .is_some_and(|rest| binding_pattern_binds_declare(&rest.argument))
        }
        BindingPattern::AssignmentPattern(assign) => binding_pattern_binds_declare(&assign.left),
    }
}
