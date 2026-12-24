/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{IteratorPrototype, iterator_prototype};
use crate::emit::collections::legacy::entry_point;
use crate::emit::{Arguments, Expr, Ident, Literal, Path, Source, rust};
use crate::names::{implementation_path, module_name, wrapper_host_class};
use crate::resolve::PropertyKey;
use crate::resolve::{Interface, Model};
use crate::syntax::{InterfaceKind, MemberKind, SpecialOperation};

// Sorting root-to-leaf paths puts each class immediately before its entire subtree.
// Include Rust implementations whose bindings are still emitted by Python.
fn wrapper_ids(model: &Model<'_>) -> Source {
    let mut paths: Vec<Vec<_>> = model
        .interfaces
        .values()
        .filter(|interface| interface.kind == InterfaceKind::Interface && interface.implemented_in_rust())
        .map(|interface| {
            model
                .inheritance_stack(interface)
                .into_iter()
                .rev()
                .map(|ancestor| ancestor.name)
                .collect()
        })
        .collect();
    paths.sort_unstable();
    let mut last = std::collections::HashMap::new();
    for (index, path) in paths.iter().enumerate() {
        for &name in path {
            last.insert(name, index + 1);
        }
    }

    let mut ids = Source::default();
    let mut entries = Source::default();
    for (index, path) in paths.iter().enumerate() {
        let name = *path.last().unwrap();
        let id = Ident::new(module_name(name).to_ascii_uppercase());
        let class = Ident::new(wrapper_host_class(name));
        let first = index + 1;
        let end = last[name];
        rust!(ids, "pub(crate) const $id: u16 = $first;");
        rust!(entries, "($class.host_class(), $end),");
    }
    rust! {r#"
        pub(crate) mod ids {
            $ids
        }

        pub(crate) static WRAPPER_CLASSES: &[(&JSHostClass, u16)] = &[
            $entries
        ];
    "#}
}

pub(super) fn wrapper_classes(model: &Model<'_>) -> Source {
    let mut classes = Source::default();
    classes.block(4, &wrapper_ids(model));
    classes.newline();
    for interface in model
        .interfaces
        .values()
        .filter(|interface| interface.kind == InterfaceKind::Interface && model.rust_binding(interface).is_ok())
    {
        classes.block(4, &wrapper_class(model, interface));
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
    classes
}

fn wrapper_class(model: &Model<'_>, interface: &Interface<'_>) -> Source {
    let name = Literal(interface.name);
    let class = Ident::new(wrapper_host_class(interface.name));
    let id = Ident::new(module_name(interface.name).to_ascii_uppercase());
    let implementation = Path::new(implementation_path(interface.name, &interface.definition.source.path));
    let parent = match interface.parent {
        Some(parent) => Expr::new(format!(
            "super::wrapper_classes::{}.host_class()",
            wrapper_host_class(parent)
        )),
        None => Expr::new("&crate::bindings::wrapper::web_bindings_rust_interface_wrapper_host_class"),
    };

    let chain = model.inheritance_stack(interface);
    let owner = |key| chain.iter().copied().find(|ancestor| ancestor.has_property_getter(key));
    let indexed = owner(PropertyKey::Indexed);
    let named = owner(PropertyKey::Named);

    let (hooks, flags) = if interface.extended_attributes.contains("Global") {
        let flags = if named.is_some() || indexed.is_some() {
            rust! {r#"
                PLATFORM_OBJECT_HOST_CLASS_FLAGS
                    | JS_HOST_CLASS_IS_GLOBAL_OBJECT
                    | JS_HOST_CLASS_IMMUTABLE_PROTOTYPE
                    | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE,
            "#}
        } else {
            rust!(
                "PLATFORM_OBJECT_HOST_CLASS_FLAGS | JS_HOST_CLASS_IS_GLOBAL_OBJECT | JS_HOST_CLASS_IMMUTABLE_PROTOTYPE,"
            )
        };
        ("web_bindings_global_platform_object_hooks", flags)
    } else if named.is_some() {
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
        let flags = if chain.iter().any(|ancestor| !ancestor.implemented_in_rust()) {
            rust!("PLATFORM_OBJECT_HOST_CLASS_FLAGS,")
        } else {
            rust!("JS_HOST_CLASS_IS_PLATFORM_OBJECT | JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY,")
        };
        (hooks, flags)
    };
    let hooks = Ident::new(hooks);
    let arguments = rust! {r#"
        JS_HOST_CLASS_OBJECT,
        $name,
        Some($parent),
        (&raw const $hooks).cast(),
        $flags
    "#};
    if indexed.is_none() && named.is_none() {
        return rust! {r#"
            pub(crate) static $class: WrapperClass<$implementation> = WrapperClass::new($name, JSHostClass {
                embedder_id: ids::$id,
                ..JSHostClass::new(
                    $arguments
                )
            });
        "#};
    }

    let info = Ident::new(format!(
        "{}_WRAPPER_LEGACY_PLATFORM_OBJECT_INFO",
        module_name(interface.name).to_ascii_uppercase()
    ));
    let fields = legacy_platform_object_info(&chain, indexed, named);
    rust! {r#"
        static $info: LegacyPlatformObjectInfo = LegacyPlatformObjectInfo {
            $fields
            ..LegacyPlatformObjectInfo::NONE
        };

        pub(crate) static $class: WrapperClass<$implementation> = WrapperClass::new($name, JSHostClass {
            embedder_id: ids::$id,
            user_data: (&raw const $info).cast(),
            ..JSHostClass::new(
                $arguments
            )
        });
    "#}
}

fn hook(owner: &Interface<'_>, name: &str) -> Source {
    let module = Ident::new(module_name(owner.name));
    let entry = entry_point(&module, name);
    let field = Ident::new(name);
    let callback = Arguments::new([Expr::new(format!("super::{module}::{entry}"))]);
    rust!("$field: Some$callback,")
}

fn legacy_platform_object_info(
    chain: &[&Interface<'_>],
    indexed: Option<&Interface<'_>>,
    named: Option<&Interface<'_>>,
) -> Source {
    let interface = chain[0];
    let mut flags = Source::default();
    let mut hooks = Source::default();
    if interface.extended_attributes.contains("Global") {
        rust!(flags, "has_global_interface_extended_attribute: true,");
    }

    if let Some(indexed) = indexed {
        rust!(flags, "supports_indexed_properties: true,");
        hooks.append(&hook(indexed, "item_value"));
        for usage in &indexed.members {
            let MemberKind::Operation {
                name,
                special: Some(SpecialOperation::Setter),
                ..
            } = &usage.member.kind
            else {
                continue;
            };
            if usage.property_key != Some(PropertyKey::Indexed) {
                continue;
            }
            rust!(flags, "has_indexed_property_setter: true,");
            if name.is_some() {
                rust!(flags, "indexed_property_setter_has_identifier: true,");
                hooks.append(&hook(indexed, "set_value_of_indexed_property"));
            } else {
                hooks.append(&hook(indexed, "set_value_of_new_indexed_property"));
                hooks.append(&hook(indexed, "set_value_of_existing_indexed_property"));
            }
        }
    }

    if let Some(named) = named {
        rust!(flags, "supports_named_properties: true,");
        hooks.append(&hook(named, "named_item_value"));
        if chain
            .iter()
            .any(|owner| owner.extended_attributes.contains("LegacyUnenumerableNamedProperties"))
        {
            rust!(
                flags,
                "has_legacy_unenumerable_named_properties_interface_extended_attribute: true,"
            );
        }
        if chain
            .iter()
            .any(|owner| owner.extended_attributes.contains("LegacyOverrideBuiltIns"))
        {
            rust!(
                flags,
                "has_legacy_override_built_ins_interface_extended_attribute: true,"
            );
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
            if *special == SpecialOperation::Getter || usage.property_key != Some(PropertyKey::Named) {
                continue;
            }
            if *special == SpecialOperation::Setter {
                rust!(flags, "has_named_property_setter: true,");
                if name.is_some() {
                    rust!(flags, "named_property_setter_has_identifier: true,");
                    hooks.append(&hook(named, "set_value_of_named_property"));
                } else {
                    hooks.append(&hook(named, "set_value_of_new_named_property"));
                    hooks.append(&hook(named, "set_value_of_existing_named_property"));
                }
            } else {
                rust!(flags, "has_named_property_deleter: true,");
                if name.is_some() {
                    rust!(flags, "named_property_deleter_has_identifier: true,");
                }
                hooks.append(&hook(named, "delete_value"));
            }
        }
        hooks.append(&hook(named, "supported_property_names"));
        hooks.append(&hook(named, "is_supported_property_name"));
    }

    rust! {r#"
        $flags
        $hooks
    "#}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::Module;

    #[test]
    fn only_eligible_interfaces_contribute_wrapper_classes() {
        let modules = [Module::fixture(
            "Example/Control.idl",
            "interface External {};
                   [ImplementedIn=Rust] interface Deferred : External {};
                   [ImplementedIn=Rust] interface Base {
                       getter DOMString (unsigned long index);
                   };
                   [ImplementedIn=Rust] interface Derived : Base {
                       getter DOMString (DOMString name);
                   };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let output = wrapper_classes(&model).into_string();
        assert!(!output.contains("EXTERNAL_WRAPPER_HOST_CLASS"));
        assert!(!output.contains("static DEFERRED_WRAPPER_HOST_CLASS"));
        assert!(output.contains("(DEFERRED_WRAPPER_HOST_CLASS.host_class(), 3)"));
        assert!(output.contains("(BASE_WRAPPER_HOST_CLASS.host_class(), 2)"));
        assert!(output.contains("(DERIVED_WRAPPER_HOST_CLASS.host_class(), 2)"));
        assert!(output.contains("Some(super::wrapper_classes::BASE_WRAPPER_HOST_CLASS.host_class())"));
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
    fn named_property_visibility_honors_inherited_legacy_override_built_ins() {
        let modules = [Module::fixture(
            "Example/Collection.idl",
            "[ImplementedIn=Rust] interface Collection {};
                   [LegacyOverrideBuiltIns] partial interface Collection { getter DOMString (DOMString name); };
                   [ImplementedIn=Rust] interface Derived : Collection {};
                   [ImplementedIn=Rust] interface Leaf : Derived {};
                   [ImplementedIn=Rust] interface Other { getter DOMString (DOMString name); };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let output = wrapper_classes(&model).into_string();
        let flag = "has_legacy_override_built_ins_interface_extended_attribute: true";
        assert_eq!(output.matches(flag).count(), 3);
    }

    #[test]
    fn special_operation_keys_use_the_resolved_type() {
        let bindings = |index: &str, name: &str| {
            let modules = [Module::fixture(
                "DOM/Collection.idl",
                format!(
                    "[ImplementedIn=Rust] interface Collection {{
                    readonly attribute unsigned long length;
                    getter DOMString ({index} index);
                    setter undefined ({index} index, DOMString value);
                    getter DOMString ({name} name);
                    setter undefined ({name} name, DOMString value);
                    deleter boolean ({name} name);
                }};
                typedef unsigned long Index;
                typedef DOMString Key;
                typedef Key Name;"
                ),
            )
            .unwrap()];
            let model = Model::resolve(&modules).unwrap();
            let module = crate::emit::Bindings::new(&model).interface("Collection").unwrap();
            (module.into_string(), wrapper_classes(&model).into_string())
        };
        assert_eq!(bindings("Index", "Name"), bindings("unsigned long", "DOMString"));
    }

    #[test]
    fn identified_indexed_setter_registers_one_hook() {
        let modules = [Module::fixture(
            "DOM/A.idl",
            "[ImplementedIn=Rust] interface A {
                readonly attribute unsigned long length;
                getter DOMString (unsigned long index);
                setter undefined setItem(unsigned long index, DOMString value);
            };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let output = wrapper_classes(&model).into_string();
        assert!(output.contains("indexed_property_setter_has_identifier: true"));
        assert!(
            output.contains("set_value_of_indexed_property: Some(super::a::web_rust_a_set_value_of_indexed_property)")
        );
        assert!(!output.contains("set_value_of_new_indexed_property"));
        assert!(!output.contains("set_value_of_existing_indexed_property"));
    }

    #[test]
    fn inherited_setters_and_deleters_recover_the_declaring_interface() {
        use crate::emit::interface::Bindings;

        for (members, hooks) in [
            (
                "readonly attribute unsigned long length;
                 getter DOMString? item(unsigned long index);
                 setter undefined setItem(unsigned long index, DOMString value);
                 getter DOMString? getItem(DOMString name);
                 setter undefined setNamedItem(DOMString name, DOMString value);
                 deleter boolean removeItem(DOMString name);",
                &[
                    "set_value_of_indexed_property",
                    "set_value_of_named_property",
                    "delete_value",
                ][..],
            ),
            (
                "getter DOMString (DOMString name);
                 setter undefined (DOMString name, DOMString value);
                 deleter undefined (DOMString name);",
                &[
                    "set_value_of_new_named_property",
                    "set_value_of_existing_named_property",
                    "delete_value",
                ][..],
            ),
            (
                "readonly attribute unsigned long length;
                 getter DOMString? (unsigned long index);
                 setter undefined (unsigned long index, DOMString value);",
                &[
                    "set_value_of_new_indexed_property",
                    "set_value_of_existing_indexed_property",
                ][..],
            ),
        ] {
            let modules = [Module::fixture(
                "Example/Collection.idl",
                format!(
                    "[ImplementedIn=Rust] interface Collection {{ {members} }};
                    [ImplementedIn=Rust] interface Derived : Collection {{}};
                    [ImplementedIn=Rust] interface Leaf : Derived {{}};"
                ),
            )
            .unwrap()];
            let model = Model::resolve(&modules).unwrap();
            let module = Bindings::new(&model).interface("Collection").unwrap().into_string();
            assert!(module.contains("const _: () = assert!(SUBCLASSES_SHARE_LAYOUT);"));
            assert!(module.contains("<Leaf as Inherits<Derived>>::PARENT_IS_AT_START"));
            assert!(!module.contains("enum Receiver"));
            let classes = wrapper_classes(&model).into_string();
            for hook in hooks {
                let name = format!("web_rust_collection_{hook}");
                let body = module
                    .split_once(&format!("fn {name}("))
                    .unwrap()
                    .1
                    .split_once("\n    }")
                    .unwrap()
                    .0;
                assert!(body.contains("let implementation = Receiver::from_wrapper(wrapper)"));
                assert_eq!(classes.matches(&format!("super::collection::{name}")).count(), 3);
            }
        }
    }
}
