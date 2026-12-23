/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::TypeMapper;
use crate::overloads::includes_a_nullable_type;
use crate::syntax::{DeclarationKind, InterfaceKind, TYPED_ARRAY_TYPES, Type, TypeKind};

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
                .is_some_and(|ty| ty.is_named("float") || ty.is_named("double"))
    }
}

impl TypeMapper<'_, '_> {
    pub fn classify_union(&self, ty: &Type) -> Result<UnionMembers, String> {
        let ty = self.model.resolve_type(ty);
        let TypeKind::Union(types) = &ty.kind else {
            return Err("expected a union with members".to_owned());
        };
        let mut members = UnionMembers {
            nullable: types.iter().any(includes_a_nullable_type),
            ..UnionMembers::default()
        };
        for ty in self.unions.members(&ty) {
            let name = match &ty.kind {
                TypeKind::Named(name) => name.as_str(),
                TypeKind::Union(_) => self
                    .unions
                    .runtime_type(&ty)
                    .ok_or_else(|| "expected a flattened union".to_owned())?,
                TypeKind::Parameterized { name, .. } => name.as_str(),
            };
            let declaration = self.model.definitions.get(name).map(|origin| &origin.declaration.kind);
            match name {
                "undefined" if !members.undefined => members.undefined = true,
                "bigint" if !members.bigint => members.bigint = true,
                "BufferSource" if members.buffer_source.is_none() => members.buffer_source = Some(ty),
                "ArrayBuffer" if members.array_buffer.is_none() => members.array_buffer = Some(ty),
                "SharedArrayBuffer" if members.shared_array_buffer.is_none() => members.shared_array_buffer = Some(ty),
                "ArrayBufferView" if members.array_buffer_view.is_none() => members.array_buffer_view = Some(ty),
                "DataView" if members.data_view.is_none() => members.data_view = Some(ty),
                "object" if !members.object => members.object = true,
                "boolean" if !members.boolean => members.boolean = true,
                "ByteString" | "USVString" | "DOMString" if members.string.is_none() => {
                    members.string = Some(ty);
                }
                "byte"
                | "octet"
                | "short"
                | "unsigned short"
                | "long"
                | "unsigned long"
                | "long long"
                | "unsigned long long"
                | "float"
                | "double"
                | "unrestricted float"
                | "unrestricted double"
                    if members.numeric.is_none() =>
                {
                    members.numeric = Some(ty);
                }
                "sequence" | "async_sequence" | "FrozenArray" => {
                    let TypeKind::Parameterized { parameters, .. } = &ty.kind else {
                        return Err(format!("expected a {name} element"));
                    };
                    let [element] = parameters.as_slice() else {
                        return Err(format!("expected one {name} element"));
                    };
                    match name {
                        "sequence" => members.sequence_element = Some(element.clone()),
                        "async_sequence" => members.async_sequence_element = Some(element.clone()),
                        _ => members.frozen_array_element = Some(element.clone()),
                    }
                }
                "record" if members.record.is_none() => members.record = Some(ty),
                _ if TYPED_ARRAY_TYPES.contains(&name) => members.typed_arrays.push(ty),
                _ if members.enumeration.is_none() && matches!(declaration, Some(DeclarationKind::Enumeration(_))) => {
                    members.enumeration = Some(ty);
                }
                _ if matches!(
                    declaration,
                    Some(DeclarationKind::Interface {
                        kind: InterfaceKind::Interface,
                        ..
                    })
                ) =>
                {
                    members.interfaces.push(name.to_owned());
                }
                _ if members.dictionary.is_none()
                    && matches!(declaration, Some(DeclarationKind::Dictionary { .. })) =>
                {
                    members.dictionary = Some(ty);
                }
                _ if members.callback_function.is_none()
                    && matches!(declaration, Some(DeclarationKind::Callback { .. })) =>
                {
                    members.callback_function = Some(ty);
                }
                _ if members.callback_interface.is_none()
                    && matches!(
                        declaration,
                        Some(DeclarationKind::Interface {
                            kind: InterfaceKind::CallbackInterface,
                            ..
                        })
                    ) =>
                {
                    members.callback_interface = Some(ty);
                }
                _ => return Err(format!("unsupported or indistinguishable union member {name}")),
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
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn nullable_nested_union_members_have_one_separate_null_case() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "
                typedef (DOMString or bigint) Scalar;
                typedef (Scalar? or boolean or undefined) Choice;
                typedef (DOMString? or undefined) Text;
            "
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        for name in ["Choice", "Text"] {
            let DeclarationKind::Typedef(ty) = &model.definitions[name].declaration.kind else {
                panic!()
            };
            let members = mapper.classify_union(ty).unwrap();
            assert!(members.undefined && members.nullable);
            assert_eq!(members.bigint, name == "Choice");
            assert!(mapper.union_members(ty).iter().all(|member| !member.nullable));
            assert!(model.resolve_type(ty).member_or_undefined().is_none());
        }
    }

    #[test]
    fn enum_and_restricted_float_arguments_need_their_original_name() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: r#"
                enum Auto { "auto" };
                typedef (Auto or double) Size;
                typedef (Auto or unrestricted double) Number;
                typedef (double or float) Ambiguous;
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let classify = |name: &str| {
            let DeclarationKind::Typedef(ty) = &model.definitions[name].declaration.kind else {
                panic!()
            };
            mapper.classify_union(ty)
        };
        assert!(classify("Size").unwrap().requires_identifier());
        assert!(!classify("Number").unwrap().requires_identifier());
        assert!(classify("Ambiguous").unwrap_err().contains("float"));
    }
}
