use super::admit_wire::{try_map, wire_err};
use super::ids::{FieldName, ProtocolName, RoleName, is_identifier};
use super::spec::SpecProblem;
use super::spec_protocol::{
    BriefPiece, ChildReplySpec, DisplaySectionSpec, DisplaySpec, RoleProtocolBriefSpec, SectionArg,
};
use super::template::GuideTemplate;
use core::num::NonZeroU64;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(untagged)]
enum RawSectionArg {
    Token(String),
    Field {
        #[serde(rename = "$field")]
        field: FieldName,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDisplaySectionDecl {
    view: String,
    #[serde(default)]
    args: BTreeMap<String, RawSectionArg>,
    show: Option<Vec<String>>,
    limit: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawDisplayDecl {
    title: Option<String>,
    prompt: Option<String>,
    link: Option<String>,
    #[serde(default)]
    fields: Vec<FieldName>,
    #[serde(default)]
    sections: Vec<RawDisplaySectionDecl>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawProtocolBriefDecl {
    #[serde(rename = "childReply")]
    child_reply: Option<ChildReplySpec>,
    #[serde(default)]
    fields: Vec<FieldName>,
    #[serde(default)]
    sections: Vec<RawDisplaySectionDecl>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum RawRoleBrief {
    Pieces(Vec<BriefPiece>),
    Protocols(BTreeMap<ProtocolName, RawProtocolBriefDecl>),
}

type ProtocolBriefMap = BTreeMap<ProtocolName, RoleProtocolBriefSpec>;

pub(super) fn convert_role_protocol_briefs(
    role: &RoleName,
    raw: BTreeMap<ProtocolName, RawProtocolBriefDecl>,
) -> Result<ProtocolBriefMap, Vec<SpecProblem>> {
    try_map(raw, |pname, decl| {
        let base = format!("roles.{role}.brief.{pname}");
        let sections = convert_display_sections(decl.sections, &format!("{base}.sections"))?;
        Ok(RoleProtocolBriefSpec {
            fields: decl.fields,
            sections,
            child_reply: decl.child_reply,
        })
    })
}

pub(super) fn convert_display(raw: RawDisplayDecl, path: &str) -> Result<DisplaySpec, SpecProblem> {
    let sections = convert_display_sections(raw.sections, &format!("{path}.sections"))?;
    Ok(DisplaySpec {
        title: raw.title.map(GuideTemplate::unparsed),
        prompt: raw.prompt.map(GuideTemplate::unparsed),
        link: raw.link.map(GuideTemplate::unparsed),
        fields: raw.fields,
        sections,
    })
}

fn convert_display_sections(
    raw: Vec<RawDisplaySectionDecl>,
    path: &str,
) -> Result<Vec<DisplaySectionSpec>, SpecProblem> {
    raw.into_iter()
        .enumerate()
        .map(|(i, sec)| convert_display_section(sec, &format!("{path}[{i}]")))
        .collect()
}

fn convert_display_section(
    raw: RawDisplaySectionDecl,
    path: &str,
) -> Result<DisplaySectionSpec, SpecProblem> {
    if !is_identifier(&raw.view) {
        return Err(wire_err(
            &format!("{path}.view"),
            format!("invalid view identifier {:?}", raw.view),
        ));
    }
    let mut args = BTreeMap::new();
    for (k, v) in raw.args {
        args.insert(
            k.clone(),
            convert_section_arg(v, &format!("{path}.args.{k}"))?,
        );
    }
    let limit = raw
        .limit
        .map(|n| {
            NonZeroU64::new(n)
                .ok_or_else(|| wire_err(&format!("{path}.limit"), "section limit must be >= 1"))
        })
        .transpose()?;
    Ok(DisplaySectionSpec {
        view: raw.view,
        args,
        show: raw.show,
        limit,
    })
}

fn convert_section_arg(raw: RawSectionArg, path: &str) -> Result<SectionArg, SpecProblem> {
    match raw {
        RawSectionArg::Token(tok) if tok == "$case" => Ok(SectionArg::Case),
        RawSectionArg::Token(tok) if tok == "$parent" => Ok(SectionArg::Parent),
        RawSectionArg::Token(tok) => Err(wire_err(
            path,
            format!(
                "unknown section arg {tok:?}; expected \"$case\", \"$parent\", or {{\"$field\": \"<name>\"}}"
            ),
        )),
        RawSectionArg::Field { field } => Ok(SectionArg::Field(field)),
    }
}
