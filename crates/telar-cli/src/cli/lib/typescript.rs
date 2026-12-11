use oxc::allocator::Allocator;
use oxc::codegen::Codegen;
use oxc::parser::Parser;
use oxc::semantic::SemanticBuilder;
use oxc::span::SourceType;
use oxc::transformer::{TransformOptions, Transformer};
use std::path::Path;
use std::sync::Arc;
use tsrs_compiler::diagnosticwriter::{FormattingOptions, write_format_diagnostic};
use tsrs_compiler::{
    Context, ProgramOptions, get_diagnostics_of_any_program, new_compiler_host, new_program,
};
use tsrs_core::tspath::{ComparePathsOptions, Path as TsPath};
use tsrs_vfs::{bundled, vfstest};

pub(super) const TSRS_VERSION: &str = "7.1.0-beta.tsrs6";

pub(super) const TS_CONFIG: &str = r#"{
  "compilerOptions": {
    "strict": true,
    "noEmit": true,
    "target": "ES2023",
    "lib": ["ES2023"],
    "module": "ESNext",
    "moduleResolution": "Bundler",
    "allowJs": true,
    "allowImportingTsExtensions": true,
    "skipDefaultLibCheck": true
  },
  "files": ["telar.config.ts"]
}
"#;

pub(super) fn check_types(
    files: impl IntoIterator<Item = (String, String)>,
    config: String,
) -> Result<(), String> {
    let project = "/team";
    let config_path = "/team/tsconfig.json";
    let files = files.into_iter().chain([(config_path.to_owned(), config)]);
    let fs = bundled::wrap_fs(vfstest::from_map(files, true));
    let host = new_compiler_host(
        project,
        Arc::new(fs),
        &bundled::lib_path(),
        None,
        None,
        None,
    );
    let options = host
        .get_resolved_project_reference(config_path, TsPath::new(config_path))
        .ok_or_else(|| String::from("could not read the TypeScript configuration"))?;
    let program = new_program(ProgramOptions::new(options, host));
    let checked: Vec<_> = program
        .source_files()
        .iter()
        .copied()
        .filter(|file| file.file_name().starts_with("/team/"))
        .collect();
    let errors = get_diagnostics_of_any_program(
        &Context::default(),
        program,
        Some(&checked),
        false,
        &mut |ctx, file| program.get_bind_diagnostics(ctx, file),
        &mut |ctx, file| program.get_semantic_diagnostics(ctx, file),
    );
    if let Some(error) = errors.first() {
        let format = FormattingOptions {
            compare_paths_options: ComparePathsOptions {
                use_case_sensitive_file_names: true,
                current_directory: project.to_owned(),
            },
            new_line: String::from("\n"),
        };
        let mut message = Vec::new();
        write_format_diagnostic(&mut message, *error, &format);
        let rendered = String::from_utf8_lossy(&message);
        return Err(format!("CONFIG_TYPES: {}", rendered.trim_end()));
    }
    Ok(())
}

pub(super) fn strip_types(path: &str, text: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let mut parsed = Parser::new(&allocator, text, SourceType::ts().with_module(true)).parse();
    if let Some(error) = parsed.diagnostics.first() {
        return Err(format!("{path}: {error}"));
    }
    let semantic = SemanticBuilder::new().build(&parsed.program);
    if let Some(error) = semantic.diagnostics.first() {
        return Err(format!("{path}: {error}"));
    }
    let options = TransformOptions::default();
    let transformed = Transformer::new(&allocator, Path::new(path), &options)
        .build_with_scoping(semantic.semantic.into_scoping(), &mut parsed.program);
    if let Some(error) = transformed.diagnostics.first() {
        return Err(format!("{path}: {error}"));
    }
    Ok(Codegen::new().build(&parsed.program).code)
}

#[cfg(test)]
mod tests {
    use super::TSRS_VERSION;

    #[test]
    fn tsrs_version_matches_the_workspace_pin() {
        let manifest = include_str!("../../../../../Cargo.toml");
        for krate in ["tsrs_compiler", "tsrs_core", "tsrs_vfs"] {
            let pin = format!("{krate} = \"={TSRS_VERSION}\"");
            assert!(manifest.contains(&pin), "Cargo.toml lacks {pin}");
        }
    }
}
