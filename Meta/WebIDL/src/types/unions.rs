/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::BufferUnion;
use indexmap::IndexMap;

use crate::names::definition_path;
use crate::resolve::Model;
use crate::syntax::{DeclarationKind, Type, TypeKind, TypeName};

// Only for finding the declaration of a union. Conversion still uses the annotated type at the use site.
#[derive(Debug, Eq, PartialEq, Hash)]
enum Shape {
    Named(TypeName),
    Compound(std::mem::Discriminant<TypeKind>, Vec<Shape>),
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
            kind => Self::Compound(
                std::mem::discriminant(kind),
                kind.children().iter().map(Self::of).collect(),
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct Unions<'a> {
    aliases: IndexMap<Shape, Vec<&'a str>>,
}

impl<'a> Unions<'a> {
    pub fn new(model: &Model<'a>) -> Self {
        let mut unions = Self::default();
        for (&name, definition) in &model.definitions {
            if let DeclarationKind::Typedef(ty) = &definition.declaration.kind {
                let resolved = model.resolve_type(ty);
                if matches!(resolved.kind, TypeKind::Union(_)) {
                    unions
                        .aliases
                        .entry(Shape::non_nullable(&resolved))
                        .or_default()
                        .push(name);
                }
            }
        }
        unions
    }

    pub fn aliases(&self, ty: &Type) -> &[&'a str] {
        self.aliases.get(&Shape::non_nullable(ty)).map_or(&[], Vec::as_slice)
    }

    pub fn runtime_type(&self, ty: &Type) -> Option<BufferUnion> {
        if !matches!(ty.kind, TypeKind::Union(_)) {
            return None;
        }
        let aliases = self.aliases(ty);
        [BufferUnion::ArrayBufferView, BufferUnion::BufferSource]
            .into_iter()
            .find(|alias| aliases.contains(&alias.name()))
    }

    pub fn path(&self, model: &Model<'a>, ty: &Type) -> Result<String, String> {
        match self.aliases(ty) {
            [name] => Ok(definition_path(name, &model.definitions[name].source.path)),
            [] => Ok(format!(
                "crate::bindings::anonymous_unions::{}",
                self.type_name(ty, false)?
            )),
            aliases => Err(format!("ambiguous union typedefs: {}", aliases.join(", "))),
        }
    }

    fn type_name(&self, ty: &Type, include_nullable: bool) -> Result<String, String> {
        let mut name = match &ty.kind {
            TypeKind::Named(TypeName::BigInt) => "BigInt".to_owned(),
            TypeKind::Named(name) => name
                .as_str()
                .split_ascii_whitespace()
                .map(|word| {
                    let (first, rest) = word.split_at(1);
                    first.to_ascii_uppercase() + rest
                })
                .collect(),
            TypeKind::Record(pair) => {
                let [key, value] = pair.as_ref();
                format!("{}{}Record", self.type_name(key, true)?, self.type_name(value, true)?)
            }
            TypeKind::Sequence(element) => format!("{}Sequence", self.type_name(element, true)?),
            TypeKind::AsyncSequence(element) => format!("{}AsyncSequence", self.type_name(element, true)?),
            TypeKind::FrozenArray(element) => format!("{}FrozenArray", self.type_name(element, true)?),
            TypeKind::Promise(element) => format!("{}Promise", self.type_name(element, true)?),
            TypeKind::ObservableArray(_) => return Err("cannot name a union containing ObservableArray".into()),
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
            return Ok(name.name().to_owned());
        }
        match ty.kind {
            TypeKind::Sequence(_) => Ok("Sequence".into()),
            TypeKind::AsyncSequence(_) => Ok("AsyncSequence".into()),
            TypeKind::FrozenArray(_) => Ok("FrozenArray".into()),
            TypeKind::Record(_) => Ok("Record".into()),
            _ => self.type_name(ty, true),
        }
    }

    pub fn members(&self, ty: &Type) -> Vec<Type> {
        let mut members = Vec::new();
        if let TypeKind::Union(types) = &ty.kind {
            for member in types {
                if matches!(member.kind, TypeKind::Union(_)) && self.runtime_type(member).is_none() {
                    members.extend(self.members(member));
                } else {
                    let mut member = member.clone();
                    member.nullable = false;
                    members.push(member);
                }
            }
        }
        members
    }
}

#[cfg(test)]
mod tests {
    use crate::resolve::{Model, Module};
    use crate::syntax::MemberKind;
    use crate::types::TypeMapper;

    fn module(path: &str, text: &str) -> Module {
        Module::fixture(path, text).unwrap()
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
    fn anonymous_unions_in_mixins() {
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
            "crate::bindings::anonymous_unions::LongOrUnsignedShortSequence"
        );
        assert_eq!(mapper.union_variant(&mapper.union_members(ty)[1]).unwrap(), "Sequence");
    }

    #[test]
    fn anonymous_unions_in_partial_interfaces() {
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
            "crate::bindings::anonymous_unions::BooleanOrDOMString"
        );
    }

    #[test]
    fn unrelated_interfaces_share_anonymous_unions() {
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
        for interface in ["First", "Second"] {
            let MemberKind::Attribute { ty, .. } = &model.interfaces[interface].members[0].member.kind else {
                panic!()
            };
            assert_eq!(
                mapper.union_path(ty).unwrap(),
                "crate::bindings::anonymous_unions::LongOrDOMString"
            );
        }
    }
}
