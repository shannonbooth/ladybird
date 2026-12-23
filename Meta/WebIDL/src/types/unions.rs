/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{RustType, TypeMapper, UseSite};
use indexmap::{IndexMap, IndexSet};

use crate::names::definition_path;
use crate::resolve::{Definition, Model};
use crate::syntax::{DeclarationKind, InterfaceKind, MemberKind, Type, TypeKind};

// Only for finding the declaration of a union. Conversion still uses the annotated type at the use site.
#[derive(Debug, Eq, PartialEq, Hash)]
enum Shape {
    Named(String),
    Parameterized(String, Vec<Shape>),
    Union(Vec<Shape>),
    Nullable(Box<Shape>),
}

impl Shape {
    fn of(ty: &Type) -> Self {
        let shape = Self::non_nullable(ty);
        if ty.nullable {
            Self::Nullable(Box::new(shape))
        } else {
            shape
        }
    }

    fn non_nullable(ty: &Type) -> Self {
        match &ty.kind {
            TypeKind::Named(name) => Self::Named(name.clone()),
            TypeKind::Union(members) => Self::Union(members.iter().map(Self::of).collect()),
            TypeKind::Parameterized { name, parameters } => {
                Self::Parameterized(name.clone(), parameters.iter().map(Self::of).collect())
            }
        }
    }
}

#[derive(Default)]
struct Owners<'a> {
    aliases: Vec<&'a str>,
    mixins: IndexSet<&'a str>,
    interfaces: IndexSet<&'a str>,
    paths: IndexSet<&'a str>,
}

#[derive(Default)]
pub(super) struct Unions<'a> {
    owners: IndexMap<Shape, Owners<'a>>,
}

impl TypeMapper<'_, '_> {
    pub fn union_member(&self, path: &str, member: &Type, from_js: bool) -> Result<RustType, String> {
        match (path, &member.kind) {
            ("crate::bindings::dom_node::NodeOrDOMString", TypeKind::Named(name)) if name == "Node" => {
                Ok(RustType::DomNode { class: name.clone() })
            }
            ("crate::dom::document::HTMLOrSVGScriptElement", TypeKind::Named(name))
                if !from_js && matches!(name.as_str(), "HTMLScriptElement" | "SVGScriptElement") =>
            {
                Ok(RustType::DomNode { class: name.clone() })
            }
            ("crate::html::html_all_collection::HTMLCollectionOrElement", TypeKind::Named(name))
                if !from_js && name == "HTMLCollection" =>
            {
                self.rust_type(member, UseSite::Result)
            }
            _ => self.definition_member(member, from_js),
        }
    }
}

fn shared_module(name: &str) -> Option<&'static str> {
    Some(match name {
        "BooleanOrMediaTrackConstraints" => "crate::media_capture::media_stream_constraints",
        "DOMStringOrDOMStringSequence" => "crate::bindings::conversions",
        "NodeOrDOMString" => "crate::bindings::dom_node",
        "SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions" => "crate::trusted_types::trusted_html_parser_options",
        "TrustedHTMLOrDOMString" => "crate::trusted_types::trusted_html",
        "TrustedScriptOrDOMString" => "crate::trusted_types::trusted_script",
        "TrustedScriptURLOrUSVString" => "crate::trusted_types::trusted_script_url",
        _ => return None,
    })
}

impl<'a> Unions<'a> {
    pub fn new(model: &Model<'a>) -> Self {
        let mut unions = Self::default();
        for (&name, definition) in &model.definitions {
            if let DeclarationKind::Typedef(ty) = &definition.declaration.kind {
                let resolved = model.resolve_type(ty);
                if matches!(resolved.kind, TypeKind::Union(_)) {
                    unions
                        .owners
                        .entry(Shape::non_nullable(&resolved))
                        .or_default()
                        .aliases
                        .push(name);
                }
            }
        }
        for interface in model.interfaces.values() {
            for usage in &interface.members {
                let owner = model.definitions[usage.origin.declaration.name.as_str()];
                let mut record = |ty: &Type| unions.record(&model.resolve_type(ty), owner);
                match &usage.member.kind {
                    MemberKind::Attribute { ty, .. } => record(ty),
                    MemberKind::Operation {
                        name: Some(_),
                        return_type,
                        arguments,
                        ..
                    } => {
                        record(return_type);
                        for argument in arguments {
                            record(&argument.ty);
                        }
                    }
                    MemberKind::Constructor { arguments } => {
                        for argument in arguments {
                            record(&argument.ty);
                        }
                    }
                    _ => {}
                }
            }
        }
        for dictionary in model.dictionaries.values() {
            for &(origin, member) in &dictionary.members {
                let owner = model.definitions[origin.declaration.name.as_str()];
                unions.record(&model.resolve_type(&member.ty), owner);
            }
        }
        unions
    }

    fn record(&mut self, ty: &Type, origin: Definition<'a>) {
        let children = match &ty.kind {
            TypeKind::Named(_) => return,
            TypeKind::Parameterized { parameters, .. } => parameters,
            TypeKind::Union(members) => {
                let owners = self.owners.entry(Shape::non_nullable(ty)).or_default();
                match origin.declaration.kind {
                    DeclarationKind::Interface {
                        kind: InterfaceKind::Mixin,
                        ..
                    } => {
                        owners.mixins.insert(&origin.source.path);
                    }
                    DeclarationKind::Interface { .. } => {
                        owners.interfaces.insert(&origin.declaration.name);
                        owners.paths.insert(&origin.source.path);
                    }
                    _ => {
                        owners.paths.insert(&origin.source.path);
                    }
                }
                members
            }
        };
        for child in children {
            self.record(child, origin);
        }
    }

    pub fn aliases(&self, ty: &Type) -> &[&'a str] {
        self.owners
            .get(&Shape::non_nullable(ty))
            .map_or(&[], |owners| &owners.aliases)
    }

    pub fn runtime_type(&self, ty: &Type) -> Option<&'static str> {
        if !matches!(ty.kind, TypeKind::Union(_)) {
            return None;
        }
        let aliases = self.aliases(ty);
        ["ArrayBufferView", "BufferSource"]
            .into_iter()
            .find(|alias| aliases.contains(alias))
    }

    pub fn path(&self, model: &Model<'a>, ty: &Type) -> Result<String, String> {
        match self.aliases(ty) {
            [name] => return Ok(definition_path(name, &model.definitions[name].source.path)),
            [] => {}
            aliases => return Err(format!("ambiguous union typedefs: {}", aliases.join(", "))),
        }
        let name = self.type_name(ty, false)?;
        if let Some(module) = shared_module(&name) {
            return Ok(format!("{module}::{name}"));
        }
        let Some(owners) = self.owners.get(&Shape::non_nullable(ty)) else {
            return Err(format!("no declaration for union {name}"));
        };
        let paths = if owners.mixins.is_empty() {
            &owners.paths
        } else {
            &owners.mixins
        };
        if paths.len() == 1 {
            return Ok(definition_path(&name, paths[0]));
        }
        if owners.mixins.is_empty() && paths.len() == owners.interfaces.len() {
            for &root in &owners.interfaces {
                if let Some(children) = model.descendants.get(root)
                    && owners
                        .interfaces
                        .iter()
                        .all(|other| *other == root || children.contains(other))
                {
                    return Ok(definition_path(&name, &model.definitions[root].source.path));
                }
            }
        }
        Err(format!("ambiguous owner of union {name}: {paths:?}"))
    }

    fn type_name(&self, ty: &Type, include_nullable: bool) -> Result<String, String> {
        let mut name = match &ty.kind {
            TypeKind::Named(name) => name
                .split_ascii_whitespace()
                .map(|word| {
                    let (first, rest) = word.split_at(1);
                    first.to_ascii_uppercase() + rest
                })
                .collect(),
            TypeKind::Parameterized { name, parameters } => match (name.as_str(), parameters.as_slice()) {
                ("record", [key, value]) => {
                    format!("{}{}Record", self.type_name(key, true)?, self.type_name(value, true)?)
                }
                ("sequence", [element]) => format!("{}Sequence", self.type_name(element, true)?),
                _ => return Err(format!("cannot name a union containing {name}")),
            },
            TypeKind::Union(members) => match self.aliases(ty) {
                [alias] => (*alias).to_owned(),
                _ => members
                    .iter()
                    .map(|member| self.type_name(member, true))
                    .collect::<Result<Vec<_>, _>>()?
                    .join("Or"),
            },
        };
        if include_nullable && ty.nullable {
            name.push_str("OrNull");
        }
        Ok(name)
    }

    pub fn variant(&self, ty: &Type) -> Result<String, String> {
        if let Some(name) = self.runtime_type(ty) {
            return Ok(name.to_owned());
        }
        if let TypeKind::Parameterized { name, .. } = &ty.kind {
            match name.as_str() {
                "sequence" => return Ok("Sequence".to_owned()),
                "record" => return Ok("Record".to_owned()),
                _ => {}
            }
        }
        self.type_name(ty, true)
    }

    pub fn members<'t>(&self, ty: &'t Type) -> Vec<&'t Type> {
        let mut members = Vec::new();
        if let TypeKind::Union(types) = &ty.kind {
            for member in types {
                if matches!(member.kind, TypeKind::Union(_)) && self.runtime_type(member).is_none() {
                    members.extend(self.members(member));
                } else {
                    members.push(member);
                }
            }
        }
        members
    }
}

#[cfg(test)]
mod tests {
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};
    use crate::syntax::MemberKind;
    use crate::types::TypeMapper;

    fn module(path: &str, text: &str) -> Module {
        Module::parse(SourceFile {
            path: path.into(),
            text: text.into(),
        })
        .unwrap()
    }

    #[test]
    fn nested_unions_keep_runtime_members() {
        let modules = [
            module("WebIDL/Buffer.idl", "typedef (ArrayBuffer or DataView) BufferSource;"),
            module(
                "Test/Sink.idl",
                "typedef (BufferSource or DOMString) Input; interface Sink { attribute Input? input; };",
            ),
        ];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let MemberKind::Attribute { ty, .. } = &model.interfaces["Sink"].members[0].member.kind else {
            panic!()
        };
        assert_eq!(mapper.union_path(ty).unwrap(), "crate::test::sink::Input");
        let members = mapper.union_members(ty);
        assert_eq!(members.len(), 2);
        assert_eq!(mapper.union_variant(&members[0]).unwrap(), "BufferSource");
    }

    #[test]
    fn anonymous_union_owned_by_mixin() {
        let modules = [
            module(
                "Test/Shared.idl",
                "interface mixin Shared { attribute (long or sequence<unsigned short>) values; };",
            ),
            module("Test/Sink.idl", "interface Sink {}; Sink includes Shared;"),
        ];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let MemberKind::Attribute { ty, .. } = &model.interfaces["Sink"].members[0].member.kind else {
            panic!()
        };
        assert_eq!(
            mapper.union_path(ty).unwrap(),
            "crate::test::shared::LongOrUnsignedShortSequence"
        );
        assert_eq!(mapper.union_variant(&mapper.union_members(ty)[1]).unwrap(), "Sequence");
    }

    #[test]
    fn partial_members_use_the_primary_interface_module() {
        let modules = [
            module("DOM/Element.idl", "interface Element {};"),
            module(
                "CSS/CSS.idl",
                "partial interface Element { attribute (boolean or DOMString) value; };",
            ),
        ];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let MemberKind::Attribute { ty, .. } = &model.interfaces["Element"].members[0].member.kind else {
            panic!()
        };
        assert_eq!(
            mapper.union_path(ty).unwrap(),
            "crate::dom::element::BooleanOrDOMString"
        );
    }

    #[test]
    fn unrelated_owners_are_ambiguous() {
        let modules = [
            module(
                "Test/First.idl",
                "interface First { attribute (long or DOMString) value; };",
            ),
            module(
                "Test/Second.idl",
                "interface Second { attribute (long or DOMString)? value; };",
            ),
        ];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let MemberKind::Attribute { ty, .. } = &model.interfaces["First"].members[0].member.kind else {
            panic!()
        };
        let error = mapper.union_path(ty).unwrap_err();
        assert!(error.contains("First.idl") && error.contains("Second.idl"));
    }
}
