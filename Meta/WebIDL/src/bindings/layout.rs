/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use indexmap::{IndexMap, IndexSet};

use crate::emit::interface::Exposure;
use crate::emit::{Ident, Path};
use crate::names::{implementation_path, module_name};
use crate::resolve::{Interface, Model};
use crate::syntax::{InterfaceKind, MemberKind, Type, TypeKind};

#[derive(Default)]
pub struct Layout {
    pub event: Option<Event>,
    pub location: bool,
    pub direct_getters: IndexMap<String, DirectGetter>,
    pub cached_accessors: IndexSet<String>,
    pub cached_attributes: IndexSet<String>,
    pub unforgeable: IndexSet<String>,
    pub unscopable: IndexMap<String, Exposure>,
}

pub struct Event {
    pub parent: Option<Path>,
}

pub struct DirectGetter {
    pub descriptor: Ident,
    pub field: Ident,
    pub kinds: &'static str,
}

fn direct_getter(model: &Model<'_>, ty: &Type, name: &str, field: &str) -> Result<DirectGetter, String> {
    let result = model.resolve_type(ty);
    let is_interface =
        |ty: &Type| matches!(&ty.kind, TypeKind::Named(name) if model.interfaces.contains_key(name.as_str()));
    let kinds = match &result.kind {
        TypeKind::Union(types) if types.iter().all(is_interface) => "Pointer | CompressedPointer",
        _ if is_interface(&result) => "Pointer | CompressedPointer",
        TypeKind::Named(ty) if !result.nullable => match ty.as_str() {
            "boolean" => "Flag | HasCompressedPointer",
            "octet" => "Uint8",
            "unsigned short" => "Uint8 | Uint16",
            "unsigned long" => "Uint32 | IndexedLength",
            "short" => "Int16",
            "long" => "Int32",
            "float" => "Float32",
            "double" => "Float64",
            _ => return Err(format!("unsupported [DirectGetter] result {ty} on {name}")),
        },
        _ => return Err(format!("unsupported [DirectGetter] result on {name}")),
    };
    let stem = module_name(name).to_ascii_uppercase();
    let field = if field.is_empty() {
        stem.clone()
    } else {
        field.to_ascii_uppercase()
    };
    Ok(DirectGetter {
        descriptor: Ident::new(format!("{stem}_DIRECT_GETTER")),
        field: Ident::new(format!("{field}_GETTER")),
        kinds,
    })
}

pub fn layout(model: &Model<'_>, interface: &Interface<'_>) -> Result<Layout, String> {
    let event = model
        .inheritance_stack(interface)
        .iter()
        .any(|ancestor| ancestor.name == "Event");
    let mut layout = Layout {
        event: event.then(|| Event {
            parent: interface.parent.map(|name| {
                Path::new(implementation_path(
                    name,
                    &model.interfaces[name].definition.source.path,
                ))
            }),
        }),
        location: interface.name == "Location",
        ..Layout::default()
    };

    let mut operations = IndexSet::new();
    for usage in &interface.members {
        let attributes = &usage.extended_attributes;
        if attributes.contains("FIXME") {
            continue;
        }
        let unforgeable = attributes.contains("LegacyUnforgeable");
        let (name, ty) = match &usage.member.kind {
            MemberKind::Attribute {
                name,
                ty,
                readonly,
                is_static: false,
                ..
            } => {
                if attributes.contains("CachedAccessor") {
                    if !readonly {
                        return Err(format!("[CachedAccessor] requires a read-only attribute on {name}"));
                    }
                    layout.cached_accessors.insert(name.clone());
                }
                if attributes.contains("CachedAttribute") {
                    if !readonly || !unforgeable {
                        return Err(format!(
                            "[CachedAttribute] requires a read-only [LegacyUnforgeable] attribute on {name}"
                        ));
                    }
                    layout.cached_attributes.insert(name.clone());
                }
                (name, ty)
            }
            MemberKind::Operation {
                name: Some(name),
                return_type,
                arguments,
                is_static: false,
                ..
            } => {
                let first = operations.insert(name);
                if (attributes.contains("DirectGetter") && (!first || !arguments.is_empty() || unforgeable))
                    || layout.direct_getters.contains_key(name)
                {
                    return Err(format!(
                        "[DirectGetter] requires one regular zero-argument operation on {name}"
                    ));
                }
                (name, return_type)
            }
            _ if attributes.contains("Unscopable") => {
                return Err("[Unscopable] requires a regular attribute or operation".into());
            }
            _ => continue,
        };
        if let Some(value) = attributes.get("Unscopable") {
            if !value.is_empty() || interface.kind == InterfaceKind::Namespace {
                return Err(format!("invalid [Unscopable] on {name}"));
            }
            let exposure = Exposure::new(&interface.extended_attributes, attributes)?;
            layout.unscopable.insert(name.clone(), exposure);
        }
        if unforgeable {
            layout.unforgeable.insert(name.clone());
        }
        if let Some(field) = attributes.get("DirectGetter") {
            layout
                .direct_getters
                .insert(name.clone(), direct_getter(model, ty, name, field)?);
        }
    }
    Ok(layout)
}
