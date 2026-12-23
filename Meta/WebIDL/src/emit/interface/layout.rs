/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Exposure, Interface, MemberUse};
use crate::emit::{Arguments, Expr, Ident, Path, Source, rust};
use crate::names::{implementation_path, module_name, wrapper_host_class};
use crate::resolve::{self, Model};
use crate::syntax::{InterfaceKind, MemberKind, Type, TypeKind};

#[derive(Default)]
pub struct Layout {
    pub event: Option<Event>,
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
            "double" | "unrestricted double" => "Float64",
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
    Layout {
        event: event.then(|| Event {
            parent: interface.parent.map(|name| {
                Path::new(implementation_path(
                    name,
                    &model.interfaces[name].definition.source.path,
                ))
            }),
        }),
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
            is_static,
            readonly,
            ..
        } => (name, ty, *is_static, *readonly),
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
        exposure: Exposure::new(&interface.extended_attributes, attributes)?,
        direct_getter,
        cached_accessor,
        cached_attribute,
        unforgeable,
        unscopable,
    })
}

pub(super) fn event_interface(event: &Event) -> Source {
    let assertions = if let Some(parent) = &event.parent {
        rust! {r#"
            const _: () = assert!(
                <Implementation as interface::Inherits<$parent>>::PARENT_IS_AT_START
                    && Wrapped::<Implementation>::IMPLEMENTATION_OFFSET_IN_CELL
                        == Wrapped::<$parent>::IMPLEMENTATION_OFFSET_IN_CELL
            );
        "#}
    } else {
        Source::default()
    };
    rust! {r#"
        $assertions
        const _: () = {
            fn require_event<T: crate::dom::event::EventInterface>() {}
            let _ = require_event::<Implementation>;
        };
    "#}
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
        entries.append(&rust!("$projection.parent::<Self>(),"));
    }
    rust! {r#"
        const SUBCLASSES: &'static [interface::InlineClass<Self>] = &[
            $entries
        ];
    "#}
}

pub(super) fn subclass_layout(interface: &Interface<'_>) -> Source {
    let mut imports = Source::default();
    let mut checks = Source::default();
    for (index, descendant) in interface.inheritance.descendants.iter().enumerate() {
        let path = &descendant.implementation;
        let name = &descendant.name;
        imports.append(&rust!("use $path;"));
        let parent = match descendant.intermediate_parents.first() {
            Some(path) => path.as_str().rsplit("::").next().unwrap(),
            None => "Implementation",
        };
        let check = Expr::new(format!("<{name} as Inherits<{parent}>>::PARENT_IS_AT_START"));
        if index == 0 {
            checks.append(&rust!("$check"));
        } else {
            checks.block(4, &rust!("&& $check"));
        }
        checks.block(
            4,
            &rust! {r#"
                && Wrapped::<$name>::IMPLEMENTATION_OFFSET_IN_CELL
                    == Wrapped::<Implementation>::IMPLEMENTATION_OFFSET_IN_CELL
            "#},
        );
    }
    rust! {r#"
        const SUBCLASSES_SHARE_LAYOUT: bool = {
            use crate::bindings::interface::Inherits;
            $imports

            $checks
        };
    "#}
}

pub(super) fn direct_getters(interface: &Interface<'_>) -> Source {
    let mut result = Source::default();
    let wrapper = Ident::new(wrapper_host_class(interface.idl.name));
    let getters = interface
        .property_layouts()
        .filter_map(|(name, layout)| layout.direct_getter.as_ref().map(|getter| (name, getter)));
    let subclasses = if interface.inheritance.descendants.is_empty() {
        Expr::new("false")
    } else {
        Expr::new("SUBCLASSES_SHARE_LAYOUT")
    };
    for (name, getter) in getters {
        let descriptor = &getter.descriptor;
        let field = &getter.field;
        let message = format!("Invalid [DirectGetter] field for {}.{name}", interface.idl.name);
        let assertion = Arguments::new([
            Expr::new(format!("matches!(field.kind, {})", getter.kinds)),
            Expr::new(format!("{message:?}")),
        ]);
        result.append(&rust! {r#"
            static $descriptor: libjs_rust::api::DirectGetter = {
                use libweb_rust::dom::direct_getters::FieldKind::*;
                let field = Implementation::$field;
                assert!$assertion;
                interface::rust_direct_getter_for_class::<Implementation>(
                    super::wrapper_classes::$wrapper.host_class(),
                    field,
                    $subclasses,
                )
            };
        "#});
    }
    result
}

#[cfg(test)]
mod tests {
    use crate::emit::Bindings;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn event_layout_and_getter_descriptors_match_the_wrapper_hooks() {
        let modules = [Module::parse(SourceFile {
            path: "DOM/Event.idl".into(),
            text: "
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
            "
            .into(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let bindings = Bindings::new(&model);
        let emit = |name| bindings.interface(name).unwrap().into_string();

        let event = emit("Event");
        assert!(event.contains("let _ = require_event::<Implementation>;"));
        assert!(event.contains("Receiver::this_implementation(vm, identifier, check_type)"));
        assert!(event.contains("let field = Implementation::EVENT_TARGET_GETTER;"));
        assert!(event.contains("matches!(field.kind, Pointer | CompressedPointer)"));
        assert!(event.contains("<PointerEvent as Inherits<MouseEvent>>::PARENT_IS_AT_START"));
        assert!(event.contains("&& Wrapped::<PointerEvent>::IMPLEMENTATION_OFFSET_IN_CELL"));
        assert!(event.contains("== Wrapped::<Implementation>::IMPLEMENTATION_OFFSET_IN_CELL"));
        assert_eq!(event.matches("const SUBCLASSES_SHARE_LAYOUT:").count(), 1);
        assert!(event.contains("fn define_unforgeable_members("));
        assert!(event.contains("Some(&IS_TRUSTED_DIRECT_GETTER)"));
        assert!(event.contains("static IS_TRUSTED_DIRECT_GETTER: libjs_rust::api::DirectGetter = {"));
        assert!(event.contains("super::wrapper_classes::EVENT_WRAPPER_HOST_CLASS.host_class(),"));
        assert!(!event.contains("LazyLock"));
        let prototype = event.split_once("fn initialize_prototype(").unwrap().1;
        assert!(!prototype.contains("isTrusted"));

        let child = emit("KeyboardEvent");
        assert!(child.contains("::PARENT_IS_AT_START"));
        assert!(child.contains("Wrapped::<Implementation>::IMPLEMENTATION_OFFSET_IN_CELL"));
        assert!(child.contains("Some(super::event::INTERFACE_NAME)"));
        assert!(!child.contains("fn define_unforgeable_members("));
        assert!(child.find(".set_is_trusted(false)").unwrap() < child.find("interface::construct_wrapper").unwrap());

        let stream = emit("TransformStream");
        assert_eq!(stream.matches("interface::define_cached_attribute(").count(), 2);
    }

    #[test]
    fn unrestricted_doubles_use_the_float64_descriptor() {
        let modules = [Module::parse(SourceFile {
            path: "Test/Example.idl".into(),
            text: "[ImplementedIn=Rust] interface Example { [DirectGetter] attribute unrestricted double x; };".into(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let module = Bindings::new(&model).interface("Example").unwrap().into_string();
        assert!(module.contains("matches!(field.kind, Float64)"));
        assert!(module.contains("web_native!(x_setter)"));
    }

    #[test]
    fn direct_operations_use_their_own_descriptor() {
        let modules = [Module::parse(SourceFile {
            path: "Test/Example.idl".into(),
            text: "[ImplementedIn=Rust] interface Example { [DirectGetter] boolean hasChildNodes(); };".into(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let module = Bindings::new(&model).interface("Example").unwrap().into_string();
        assert!(module.contains("let field = Implementation::HAS_CHILD_NODES_GETTER;"));
        assert!(module.contains("interface::define_direct_getter_operation("));
        assert!(module.contains("&HAS_CHILD_NODES_DIRECT_GETTER"));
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
            let modules = [Module::parse(SourceFile {
                path: "Test/Example.idl".into(),
                text: format!("[ImplementedIn=Rust] interface Example {{ {member} }};"),
            })
            .unwrap()];
            let model = Model::resolve(&modules).unwrap();
            assert!(Bindings::new(&model).interface("Example").is_err());
        }
    }
}
