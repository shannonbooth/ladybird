/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::TypeMapper;
use crate::syntax::{DeclarationKind, InterfaceKind, TYPED_ARRAY_TYPES, Type, TypeKind};

#[derive(Default, Debug)]
pub struct UnionMembers {
    pub interfaces: Vec<String>,
    pub enumeration: Option<Type>,
    pub typed_arrays: Vec<Type>,
    pub buffer_source: Option<Type>,
    pub array_buffer: Option<Type>,
    pub shared_array_buffer: Option<Type>,
    pub array_buffer_view: Option<Type>,
    pub callback_function: Option<Type>,
    pub sequence_element: Option<Type>,
    pub dictionary: Option<Type>,
    pub record: Option<Type>,
    pub object: bool,
    pub boolean: bool,
    pub numeric: Option<Type>,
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
        let types = self.union_members(ty);
        if types.is_empty() {
            return Err("expected a union with members".to_owned());
        }
        let mut members = UnionMembers::default();
        for ty in types {
            if ty.nullable {
                return Err("nullable union members are not supported".to_owned());
            }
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
                "BufferSource" if members.buffer_source.is_none() => members.buffer_source = Some(ty),
                "ArrayBuffer" if members.array_buffer.is_none() => members.array_buffer = Some(ty),
                "SharedArrayBuffer" if members.shared_array_buffer.is_none() => members.shared_array_buffer = Some(ty),
                "ArrayBufferView" if members.array_buffer_view.is_none() => members.array_buffer_view = Some(ty),
                "object" if !members.object => members.object = true,
                "boolean" if !members.boolean => members.boolean = true,
                "ByteString" | "USVString" | "DOMString" | "CSSOMString" if members.string.is_none() => {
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
                "sequence" if members.sequence_element.is_none() => {
                    let TypeKind::Parameterized { parameters, .. } = ty.kind else {
                        return Err("expected a sequence element".to_owned());
                    };
                    let [element] = parameters.as_slice() else {
                        return Err("expected one sequence element".to_owned());
                    };
                    members.sequence_element = Some(element.clone());
                }
                "record" if members.record.is_none() => members.record = Some(ty),
                _ if TYPED_ARRAY_TYPES.contains(&name) => members.typed_arrays.push(ty),
                _ if members.enumeration.is_none() && matches!(declaration, Some(DeclarationKind::Enumeration(_))) => {
                    members.enumeration = Some(ty);
                }
                _ if name == "WindowProxy"
                    || matches!(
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
