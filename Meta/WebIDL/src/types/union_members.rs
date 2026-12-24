/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{BufferUnion, TypeMapper};
use crate::overloads::includes_a_nullable_type;
use crate::syntax::{DeclarationKind, InterfaceKind, Type, TypeKind, TypeName};
use indexmap::IndexSet;

#[derive(Default, Debug)]
pub struct UnionMembers {
    pub undefined: bool,
    pub nullable: bool,
    pub interfaces: Vec<String>,
    pub enumeration: Option<Type>,
    pub typed_arrays: Vec<Type>,
    pub buffer_source: Option<Type>,
    pub array_buffer: Option<Type>,
    pub shared_array_buffer: Option<Type>,
    pub array_buffer_view: Option<Type>,
    pub data_view: Option<Type>,
    pub callback_function: Option<Type>,
    pub callback_interface: Option<Type>,
    pub async_sequence_element: Option<Type>,
    pub sequence_element: Option<Type>,
    pub frozen_array_element: Option<Type>,
    pub dictionary: Option<Type>,
    pub record: Option<Type>,
    pub object: bool,
    pub boolean: bool,
    pub numeric: Option<Type>,
    pub bigint: bool,
    pub string: Option<Type>,
}

impl UnionMembers {
    pub fn requires_identifier(&self) -> bool {
        self.enumeration.is_some()
            && self
                .numeric
                .as_ref()
                .is_some_and(|member_type| member_type.is(TypeName::Float) || member_type.is(TypeName::Double))
    }
}

impl TypeMapper<'_, '_> {
    pub(crate) fn classify_union(&self, union: &Type) -> Result<UnionMembers, String> {
        let TypeKind::Union(types) = &union.kind else {
            return Err("expected a union with members".to_owned());
        };
        let mut members = UnionMembers {
            nullable: types.iter().any(includes_a_nullable_type),
            ..UnionMembers::default()
        };
        let mut variants = IndexSet::new();
        for member_type in self.unions.members(union) {
            use TypeKind::Named;
            let variant = self.unions.variant(&member_type)?;
            if (members.nullable && variant == "Null") || !variants.insert(variant.clone()) {
                return Err(format!("duplicate union variant {variant}"));
            }
            let invalid = || {
                format!(
                    "unsupported or indistinguishable union member {}",
                    member_type.kind.name()
                )
            };
            match member_type.kind {
                Named(ref name) if name.is_numeric() && members.numeric.is_none() => {
                    members.numeric = Some(member_type);
                }
                Named(ref name) if name.is_string() && members.string.is_none() => members.string = Some(member_type),
                Named(TypeName::Undefined) if !members.undefined => members.undefined = true,
                Named(TypeName::BigInt) if !members.bigint => members.bigint = true,
                Named(TypeName::ArrayBuffer) if members.array_buffer.is_none() => {
                    members.array_buffer = Some(member_type);
                }
                Named(TypeName::SharedArrayBuffer) if members.shared_array_buffer.is_none() => {
                    members.shared_array_buffer = Some(member_type);
                }
                Named(TypeName::DataView) if members.data_view.is_none() => members.data_view = Some(member_type),
                Named(TypeName::Object) if !members.object => members.object = true,
                Named(TypeName::Boolean) if !members.boolean => members.boolean = true,
                Named(TypeName::TypedArray(_)) => members.typed_arrays.push(member_type),
                TypeKind::Record(_) if members.record.is_none() => members.record = Some(member_type),
                TypeKind::Sequence(element) => {
                    members.sequence_element = Some(*element);
                }
                TypeKind::AsyncSequence(element) => {
                    members.async_sequence_element = Some(*element);
                }
                TypeKind::FrozenArray(element) => {
                    members.frozen_array_element = Some(*element);
                }
                TypeKind::Union(_) => match self.unions.runtime_type(&member_type) {
                    Some(BufferUnion::ArrayBufferView) if members.array_buffer_view.is_none() => {
                        members.array_buffer_view = Some(member_type);
                    }
                    Some(BufferUnion::BufferSource) if members.buffer_source.is_none() => {
                        members.buffer_source = Some(member_type);
                    }
                    _ => return Err(invalid()),
                },
                Named(TypeName::Identifier(ref name)) => {
                    let declaration = self
                        .model
                        .definitions
                        .get(name.as_str())
                        .ok_or_else(invalid)?
                        .declaration;
                    match &declaration.kind {
                        DeclarationKind::Enumeration(_) if members.enumeration.is_none() => {
                            members.enumeration = Some(member_type);
                        }
                        DeclarationKind::Interface {
                            kind: InterfaceKind::Interface,
                            ..
                        } => members.interfaces.push(name.clone()),
                        DeclarationKind::Dictionary { .. } if members.dictionary.is_none() => {
                            members.dictionary = Some(member_type);
                        }
                        DeclarationKind::Callback { .. } if members.callback_function.is_none() => {
                            members.callback_function = Some(member_type);
                        }
                        DeclarationKind::Interface {
                            kind: InterfaceKind::CallbackInterface,
                            ..
                        } if members.callback_interface.is_none() => members.callback_interface = Some(member_type),
                        _ => return Err(invalid()),
                    }
                }
                _ => return Err(invalid()),
            }
        }
        if members.string.is_some() && members.enumeration.is_some() {
            return Err("indistinguishable string members in a union".to_owned());
        }
        if members.buffer_source.is_some() && (members.array_buffer.is_some() || members.array_buffer_view.is_some()) {
            return Err("BufferSource overlaps another union member".to_owned());
        }
        Ok(members)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::{Model, Module};

    #[test]
    fn nullable_nested_union_members_have_one_separate_null_case() {
        let modules = [Module::fixture(
            "Example/Fixture.idl",
            "
                typedef (DOMString or bigint) Scalar;
                typedef (Scalar? or boolean or undefined) Choice;
                typedef (DOMString? or undefined) Text;
            ",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        for name in ["Choice", "Text"] {
            let union = &model.typedefs[name];
            let members = mapper.classify_union(union).unwrap();
            assert!(members.undefined && members.nullable);
            assert_eq!(members.bigint, name == "Choice");
            assert!(mapper.union_members(union).iter().all(|member| !member.nullable));
            assert!(union.member_or_undefined().is_none());
        }
    }

    #[test]
    fn enum_and_restricted_float_arguments_need_their_original_name() {
        let modules = [Module::fixture(
            "Example/Fixture.idl",
            r#"
                enum Auto { "auto" };
                typedef (Auto or double) Size;
                typedef (Auto or unrestricted double) Number;
            "#,
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let classify = |name: &str| mapper.classify_union(&model.typedefs[name]);
        assert!(classify("Size").unwrap().requires_identifier());
        assert!(!classify("Number").unwrap().requires_identifier());
    }
}
