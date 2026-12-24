/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Exposure, Interface, MemberUse};
use crate::emit::{Expr, HostReceiver, Ident, Literal, Source, rust};
use crate::names::module_name;
use crate::resolve::{self, Model};
use crate::syntax::{AttributeModifier, InterfaceKind, MemberKind, Type, TypeKind, TypeName};

pub struct Layout {
    pub receiver: HostReceiver,
    pub event: bool,
    pub location: bool,
}

pub struct PropertyLayout {
    pub exposure: Exposure,
    pub direct_getter: Option<DirectGetter>,
    pub cached_accessor: bool,
    pub cached_attribute: bool,
    pub unforgeable: bool,
    pub unscopable: bool,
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
        TypeKind::Named(ty) if !result.nullable => match ty {
            TypeName::Boolean => "Flag | HasCompressedPointer",
            TypeName::Octet => "Uint8",
            TypeName::UnsignedShort => "Uint8 | Uint16",
            TypeName::UnsignedLong => "Uint32 | IndexedLength",
            TypeName::Short => "Int16",
            TypeName::Long => "Int32",
            TypeName::Float => "Float32",
            TypeName::Double | TypeName::UnrestrictedDouble => "Float64",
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

pub fn layout(model: &Model<'_>, interface: &resolve::Interface<'_>) -> Layout {
    let event = model
        .inheritance_stack(interface)
        .iter()
        .any(|ancestor| ancestor.name == "Event");
    let receiver = if !model.descendants.contains_key(interface.name) {
        HostReceiver::Exact
    } else {
        HostReceiver::Inline
    };
    Layout {
        receiver,
        event,
        location: interface.name == "Location",
    }
}

pub fn property_layout(
    model: &Model<'_>,
    interface: &resolve::Interface<'_>,
    usage: &MemberUse<'_>,
) -> Result<PropertyLayout, String> {
    let attributes = &usage.extended_attributes;
    let (name, ty, is_static, readonly) = match &usage.member.kind {
        MemberKind::Attribute {
            name,
            ty,
            modifier,
            readonly,
        } => (name, ty, *modifier == AttributeModifier::Static, *readonly),
        MemberKind::Operation {
            name: Some(name),
            return_type,
            is_static,
            ..
        } => (name, return_type, *is_static, false),
        _ => unreachable!(),
    };
    let unforgeable = attributes.contains("LegacyUnforgeable");
    let cached_accessor = attributes.contains("CachedAccessor");
    let cached_attribute = attributes.contains("CachedAttribute");
    let unscopable = attributes.contains("Unscopable");
    if cached_accessor && (!readonly || is_static) {
        return Err(format!("[CachedAccessor] requires a read-only attribute on {name}"));
    }
    if cached_attribute && (!readonly || !unforgeable || is_static) {
        return Err(format!(
            "[CachedAttribute] requires a read-only [LegacyUnforgeable] attribute on {name}"
        ));
    }
    if unscopable
        && (attributes.get("Unscopable") != Some("") || is_static || interface.kind == InterfaceKind::Namespace)
    {
        return Err(format!("invalid [Unscopable] on {name}"));
    }
    let direct_getter = attributes
        .get("DirectGetter")
        .map(|field| direct_getter(model, ty, name, field))
        .transpose()?;
    Ok(PropertyLayout {
        exposure: Exposure::new(interface.name, &interface.extended_attributes, name, attributes)?,
        direct_getter,
        cached_accessor,
        cached_attribute,
        unforgeable,
        unscopable,
    })
}

pub(super) fn inline_classes(interface: &Interface<'_>) -> Source {
    let mut descendants: Vec<_> = interface.inheritance.descendants.iter().collect();
    // Match the root-to-leaf order of the class registry.
    descendants.sort_by_cached_key(|child| {
        child
            .intermediate_parents
            .iter()
            .rev()
            .chain([&child.implementation])
            .map(|path| path.as_str().rsplit("::").next().unwrap().to_owned())
            .collect::<Vec<_>>()
    });
    let mut entries = Source::default();
    for child in descendants {
        let path = &child.implementation;
        let mut projection = format!("interface::InlineClass::<{}>::new()", path.as_str());
        for parent in &child.intermediate_parents {
            projection.push_str(&format!(".parent::<{}>()", parent.as_str()));
        }
        let projection = Expr::new(projection);
        rust!(entries, "$projection.parent::<Self>(),");
    }
    rust! {r#"
        const SUBCLASSES: &'static [interface::InlineClass<Self>] = &[
            $entries
        ];
    "#}
}

pub(super) fn direct_getters(interface: &Interface<'_>) -> Source {
    let mut result = Source::default();
    let getters = interface
        .property_layouts()
        .filter_map(|(name, layout)| layout.direct_getter.as_ref().map(|getter| (name, getter)));
    let subclasses = Expr::new((!interface.inheritance.descendants.is_empty()).to_string());
    for (name, getter) in getters {
        let descriptor = &getter.descriptor;
        let field = &getter.field;
        let message = format!("Invalid [DirectGetter] field for {}.{name}", interface.idl.name);
        let kinds = Expr::new(getter.kinds);
        let message = Literal(&message);
        rust! {result, r#"
            static $descriptor: std::sync::LazyLock<libjs_rust::api::DirectGetter> =
                std::sync::LazyLock::new(|| {
                    let field = const {
                        use libweb_rust::dom::direct_getters::FieldKind::*;
                        let field = Implementation::$field;
                        assert!(matches!(field.kind, $kinds), $message);
                        field
                    };
                    interface::rust_direct_getter::<Implementation>(field, $subclasses)
                });
        "#}
    }
    result
}

#[cfg(test)]
mod tests {
    use crate::emit::Bindings;
    use crate::resolve::{Model, Module};

    #[test]
    fn event_layout_and_getter_descriptors_match_the_wrapper_hooks() {
        let modules = [Module::fixture(
            "DOM/Event.idl",
            "
                [ImplementedIn=Rust] interface EventTarget {};
                [ImplementedIn=Rust] interface Event {
                    [DirectGetter=event_target] readonly attribute EventTarget? target;
                    [LegacyUnforgeable, DirectGetter] readonly attribute boolean isTrusted;
                };
                [ImplementedIn=Rust] interface MouseEvent : Event {};
                [ImplementedIn=Rust] interface PointerEvent : MouseEvent {};
                [ImplementedIn=Rust] interface KeyboardEvent : Event { constructor(); };
                [ImplementedIn=Rust] interface TransformStream {
                    [CachedAccessor] readonly attribute EventTarget readable;
                    [CachedAccessor] readonly attribute EventTarget writable;
                };
            ",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let bindings = Bindings::new(&model);
        let emit = |name| bindings.interface(name).unwrap().into_string();

        let event = emit("Event");
        assert!(event.contains("let _ = require_event::<Implementation>;"));
        assert!(event.contains("Receiver::this_implementation(vm, identifier, check_type)"));
        assert!(event.contains("let field = Implementation::EVENT_TARGET_GETTER;"));
        assert!(event.contains("matches!(field.kind, Pointer | CompressedPointer)"));
        assert!(event.contains("::PointerEvent>::new().parent::<crate::dom::event::MouseEvent>().parent::<Self>()"));
        assert!(event.contains("fn define_unforgeable_members("));
        assert!(event.contains("Some(&*IS_TRUSTED_DIRECT_GETTER)"));
        let prototype = event.split_once("fn initialize_prototype(").unwrap().1;
        assert!(!prototype.contains("isTrusted"));

        let child = emit("KeyboardEvent");
        assert!(child.contains("let _ = require_event::<Implementation>;"));
        assert!(child.contains("Some(super::event::INTERFACE_NAME)"));
        assert!(!child.contains("fn define_unforgeable_members("));
        assert!(child.find(".set_is_trusted(false)").unwrap() < child.find("interface::construct_wrapper").unwrap());

        let stream = emit("TransformStream");
        assert_eq!(stream.matches("interface::define_cached_attribute(").count(), 2);
    }

    #[test]
    fn unrestricted_doubles_use_the_float64_descriptor() {
        let modules = [Module::fixture(
            "Test/Example.idl",
            "[ImplementedIn=Rust] interface Example { [DirectGetter] attribute unrestricted double x; };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let module = Bindings::new(&model).interface("Example").unwrap().into_string();
        assert!(module.contains("matches!(field.kind, Float64)"));
        assert!(module.contains("X_SETTER_NATIVE"));
    }

    #[test]
    fn direct_operations_use_their_own_descriptor() {
        let modules = [Module::fixture(
            "Test/Example.idl",
            "[ImplementedIn=Rust] interface Example { [DirectGetter] boolean hasChildNodes(); };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let module = Bindings::new(&model).interface("Example").unwrap().into_string();
        assert!(module.contains("let field = Implementation::HAS_CHILD_NODES_GETTER;"));
        assert!(module.contains("interface::define_direct_getter_operation("));
        assert!(module.contains("&*HAS_CHILD_NODES_DIRECT_GETTER"));
    }

    #[test]
    fn rejects_getters_with_incompatible_member_signatures() {
        for member in [
            "[DirectGetter] DOMString title();",
            "[DirectGetter] boolean test(boolean flag);",
            "[DirectGetter] static boolean test();",
            "[DirectGetter, LegacyUnforgeable] boolean test();",
            "[DirectGetter, ImplementedAs=first] boolean test(); [ImplementedAs=second] boolean test(long value);",
            "[CachedAccessor] attribute boolean flag;",
            "[CachedAttribute] readonly attribute boolean flag;",
        ] {
            let modules = [Module::fixture(
                "Test/Example.idl",
                format!("[ImplementedIn=Rust] interface Example {{ {member} }};"),
            )
            .unwrap()];
            let model = Model::resolve(&modules).unwrap();
            assert!(Bindings::new(&model).interface("Example").is_err());
        }
    }
}
