/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{IteratorPrototype, iterator_prototype};
use crate::emit::collections::legacy::entry_point;
use crate::emit::interface::collections::{PropertyKey, property_key};
use crate::emit::{Arguments, Expr, Ident, Literal, Path, Source, rust};
use crate::names::{module_name, wrapper_host_class};
use crate::resolve::{Interface, Model};
use crate::syntax::{InterfaceKind, MemberKind, SpecialOperation};

pub(super) fn wrapper_classes(model: &Model<'_>) -> Result<Source, String> {
    let mut classes = Source::default();
    for interface in model
        .interfaces
        .values()
        .filter(|interface| interface.kind == InterfaceKind::Interface && model.rust_binding(interface).is_ok())
    {
        classes.block(4, &wrapper_class(model, interface)?);
        classes.newline();
        if let Some(iterator) = iterator_prototype(interface) {
            let stem = module_name(interface.name).to_ascii_uppercase();
            let (class, name) = match iterator {
                IteratorPrototype::Pair => (
                    format!("{stem}_ITERATOR_HOST_CLASS"),
                    format!("{}Iterator", interface.name),
                ),
                IteratorPrototype::Async => (
                    format!("{stem}_ASYNC_ITERATOR_HOST_CLASS"),
                    format!("{}AsyncIterator", interface.name),
                ),
            };
            let class = Ident::new(class);
            let name = Literal(&name);
            classes.block(
                4,
                &rust! {r#"
                pub(crate) static $class: JSHostClass =
                    JSHostClass::new(JS_HOST_CLASS_OBJECT, $name, None, core::ptr::null(), 0);
            "#},
            );
            classes.newline();
        }
    }
    Ok(classes)
}

fn wrapper_class(model: &Model<'_>, interface: &Interface<'_>) -> Result<Source, String> {
    let name = Literal(interface.name);
    let class = Ident::new(wrapper_host_class(interface.name));
    let parent = match interface.parent {
        Some(parent) => Path::new(format!("super::wrapper_classes::{}", wrapper_host_class(parent))),
        None => Path::new("crate::bindings::wrapper::web_bindings_rust_interface_wrapper_host_class"),
    };

    let chain = model.inheritance_stack(interface);
    let owner = |key| {
        chain.iter().copied().find(|ancestor| {
            ancestor.members.iter().any(|usage| {
                matches!(
                    usage.member.kind,
                    MemberKind::Operation {
                        special: Some(SpecialOperation::Getter),
                        ..
                    }
                ) && property_key(model, usage) == Some(key)
            })
        })
    };
    let indexed = owner(PropertyKey::Indexed);
    let named = owner(PropertyKey::Named);

    let (hooks, flags) = if named.is_some() {
        let hooks = if indexed.is_some() {
            "web_bindings_indexed_legacy_platform_object_hooks"
        } else {
            "web_bindings_legacy_platform_object_hooks"
        };
        let flags = if interface.name == "HTMLAllCollection" {
            rust! {r#"
                PLATFORM_OBJECT_HOST_CLASS_FLAGS
                    | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE
                    | JS_HOST_CLASS_IS_HTMLDDA,
            "#}
        } else {
            rust!("PLATFORM_OBJECT_HOST_CLASS_FLAGS | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,")
        };
        (hooks, flags)
    } else if indexed.is_some() {
        (
            "web_bindings_indexed_legacy_platform_object_hooks",
            rust!("PLATFORM_OBJECT_HOST_CLASS_FLAGS | JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE,"),
        )
    } else if interface.name == "Location" {
        (
            "web_html_location_wrapper_hooks",
            rust! {r#"
                PLATFORM_OBJECT_HOST_CLASS_FLAGS
                    | JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS
                    | JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS
                    | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
            "#},
        )
    } else {
        // https://webidl.spec.whatwg.org/#js-DOMException-specialness
        let hooks = if chain.iter().any(|ancestor| ancestor.name == "DOMException") {
            "web_bindings_dom_exception_wrapper_hooks"
        } else {
            "web_bindings_platform_object_hooks"
        };
        (
            hooks,
            rust!("JS_HOST_CLASS_IS_PLATFORM_OBJECT | JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY,"),
        )
    };
    let hooks = Ident::new(hooks);
    let arguments = rust! {r#"
        JS_HOST_CLASS_OBJECT,
        $name,
        Some(&$parent),
        (&raw const $hooks).cast(),
        $flags
    "#};
    if indexed.is_none() && named.is_none() {
        return Ok(rust! {r#"
            pub(crate) static $class: JSHostClass = JSHostClass::new(
                $arguments
            );
        "#});
    }

    let info = Ident::new(format!(
        "{}_WRAPPER_LEGACY_PLATFORM_OBJECT_INFO",
        module_name(interface.name).to_ascii_uppercase()
    ));
    let fields = legacy_platform_object_info(model, &chain, indexed, named)?;
    Ok(rust! {r#"
        static $info: LegacyPlatformObjectInfo = LegacyPlatformObjectInfo {
            $fields
            ..LegacyPlatformObjectInfo::NONE
        };

        pub(crate) static $class: JSHostClass = JSHostClass {
            user_data: (&raw const $info).cast(),
            ..JSHostClass::new(
                $arguments
            )
        };
    "#})
}

fn hook(owner: &Interface<'_>, name: &str) -> Source {
    let module = Ident::new(module_name(owner.name));
    let entry = entry_point(&module, name);
    let field = Ident::new(name);
    let callback = Arguments::new([Expr::new(format!("super::{module}::{entry}"))]);
    rust!("$field: Some$callback,")
}

fn legacy_platform_object_info(
    model: &Model<'_>,
    chain: &[&Interface<'_>],
    indexed: Option<&Interface<'_>>,
    named: Option<&Interface<'_>>,
) -> Result<Source, String> {
    let interface = chain[0];
    let mut flags = Source::default();
    let mut hooks = Source::default();
    let has_descendants = model.descendants.contains_key(interface.name);

    if let Some(indexed) = indexed {
        flags.append(&rust!("supports_indexed_properties: true,"));
        hooks.append(&hook(indexed, "item_value"));
        for usage in &interface.members {
            let MemberKind::Operation {
                name,
                special: Some(SpecialOperation::Setter),
                ..
            } = &usage.member.kind
            else {
                continue;
            };
            if property_key(model, usage) != Some(PropertyKey::Indexed) {
                continue;
            }
            if has_descendants {
                return Err(format!(
                    "{} has an unsupported inherited indexed property setter",
                    interface.name
                ));
            }
            flags.append(&rust!("has_indexed_property_setter: true,"));
            if name.is_some() {
                flags.append(&rust!("indexed_property_setter_has_identifier: true,"));
                hooks.append(&hook(interface, "set_value_of_indexed_property"));
            } else {
                hooks.append(&hook(interface, "set_value_of_new_indexed_property"));
                hooks.append(&hook(interface, "set_value_of_existing_indexed_property"));
            }
        }
    }

    if let Some(named) = named {
        flags.append(&rust!("supports_named_properties: true,"));
        hooks.append(&hook(named, "named_item_value"));
        if chain
            .iter()
            .any(|owner| owner.extended_attributes.contains("LegacyUnenumerableNamedProperties"))
        {
            flags.append(&rust!(
                "has_legacy_unenumerable_named_properties_interface_extended_attribute: true,"
            ));
        }
        if interface.extended_attributes.contains("LegacyOverrideBuiltIns") {
            flags.append(&rust!(
                "has_legacy_override_built_ins_interface_extended_attribute: true,"
            ));
        }
        for usage in &named.members {
            let MemberKind::Operation {
                name,
                special: Some(special),
                ..
            } = &usage.member.kind
            else {
                continue;
            };
            if *special == SpecialOperation::Getter || property_key(model, usage) != Some(PropertyKey::Named) {
                continue;
            }
            if has_descendants {
                return Err(format!(
                    "{} has an unsupported inherited named property setter or deleter",
                    interface.name
                ));
            }
            if *special == SpecialOperation::Setter {
                flags.append(&rust!("has_named_property_setter: true,"));
                if name.is_some() {
                    flags.append(&rust!("named_property_setter_has_identifier: true,"));
                    hooks.append(&hook(named, "set_value_of_named_property"));
                } else {
                    hooks.append(&hook(named, "set_value_of_new_named_property"));
                    hooks.append(&hook(named, "set_value_of_existing_named_property"));
                }
            } else {
                flags.append(&rust!("has_named_property_deleter: true,"));
                if name.is_some() {
                    flags.append(&rust!("named_property_deleter_has_identifier: true,"));
                }
                hooks.append(&hook(named, "delete_value"));
            }
        }
        hooks.append(&hook(named, "supported_property_names"));
        hooks.append(&hook(named, "is_supported_property_name"));
    }

    Ok(rust! {r#"
        $flags
        $hooks
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    #[test]
    fn only_eligible_interfaces_contribute_wrapper_classes() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Control.idl".to_owned(),
            text: "interface External {};
                   [ImplementedIn=Rust] interface Deferred : External {};
                   [ImplementedIn=Rust] interface Base {
                       getter DOMString (unsigned long index);
                   };
                   [ImplementedIn=Rust] interface Derived : Base {
                       getter DOMString (DOMString name);
                   };"
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let output = wrapper_classes(&model).unwrap().into_string();
        assert!(!output.contains("EXTERNAL_WRAPPER_HOST_CLASS"));
        assert!(!output.contains("DEFERRED_WRAPPER_HOST_CLASS"));
        assert!(output.contains("Some(&super::wrapper_classes::BASE_WRAPPER_HOST_CLASS)"));
        let inherited = output
            .split_once("static DERIVED_WRAPPER_LEGACY_PLATFORM_OBJECT_INFO:")
            .unwrap()
            .1
            .split_once("..LegacyPlatformObjectInfo::NONE")
            .unwrap()
            .0;
        assert!(inherited.contains("super::base::web_rust_base_item_value"));
        assert!(inherited.contains("super::derived::web_rust_derived_named_item_value"));
    }

    #[test]
    fn identified_indexed_setter_registers_one_hook() {
        let modules = [Module::parse(SourceFile {
            path: "DOM/A.idl".to_owned(),
            text: "[ImplementedIn=Rust] interface A {
                readonly attribute unsigned long length;
                getter DOMString (unsigned long index);
                setter undefined setItem(unsigned long index, DOMString value);
            };"
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let output = wrapper_classes(&model).unwrap().into_string();
        assert!(output.contains("indexed_property_setter_has_identifier: true"));
        assert!(
            output.contains("set_value_of_indexed_property: Some(super::a::web_rust_a_set_value_of_indexed_property)")
        );
        assert!(!output.contains("set_value_of_new_indexed_property"));
        assert!(!output.contains("set_value_of_existing_indexed_property"));
    }
}
