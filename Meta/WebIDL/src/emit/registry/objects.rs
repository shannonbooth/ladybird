/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::exposures::exposure_tables;
use super::{IteratorPrototype, iterator_prototype};
use crate::emit::{Expr, Ident, Literal, Source, rust};
use crate::names::module_name;
use crate::resolve::{Interface, Model};
use crate::syntax::{InterfaceKind, MemberKind};

pub(super) fn interface_objects(model: &Model<'_>) -> Result<Source, String> {
    let mut objects = Source::default();
    let mut definitions = rust!("IntrinsicDefinition::None,");
    let mut count = 1;
    let mut iterators = Source::default();
    for interface in model.interfaces.values() {
        let Some(id) = interface.id.map(usize::from) else {
            continue;
        };
        if id != count {
            return Err(format!("{} has ID {id}, expected {count}", interface.name));
        }
        count += 1;
        let module = Ident::new(module_name(interface.name));
        let constant = Ident::new(module.as_str().to_ascii_uppercase());
        if interface.kind == InterfaceKind::Namespace {
            definitions.append(&rust!("IntrinsicDefinition::Namespace(&$constant),"));
            objects.append(&namespace_definition(model, interface, &constant, &module));
        } else {
            definitions.append(&rust!("IntrinsicDefinition::Interface(&$constant),"));
            if !interface.implemented_in_rust() {
                // NB: The C++ bindings generator supplies the corresponding InterfaceDefinition.
                continue;
            }
            objects.append(&interface_definition(interface, &constant, &module)?);
        }
        objects.line(0);
        if let Some(iterator) = iterator_prototype(interface) {
            let (is_async, initialize) = match iterator {
                IteratorPrototype::Pair => (Expr::new("false"), Ident::new("initialize_iterator_prototype")),
                IteratorPrototype::Async => (Expr::new("true"), Ident::new("initialize_async_iterator_prototype")),
            };
            iterators.append(&rust! {r#"
                $id => &IteratorPrototypeDefinition {
                    is_async: $is_async,
                    initialize: super::$module::$initialize,
                },
            "#});
        }
    }

    let exposures = exposure_tables(model)?;
    let source = rust! {r#"
        $objects
        pub(crate) static INTRINSIC_DEFINITIONS: [IntrinsicDefinition; $count] = [
            $definitions
        ];

        pub(crate) fn iterator_prototype_definition(interface_name: u16) -> &'static IteratorPrototypeDefinition {
            match interface_name {
                $iterators
                _ => unreachable!("the interface has an iterator prototype object"),
            }
        }

        $exposures
    "#};
    let mut contents = Source::default();
    contents.block(4, &source);
    Ok(contents)
}

fn namespace_definition(model: &Model<'_>, namespace: &Interface<'_>, constant: &Ident, module: &Ident) -> Source {
    let mut interfaces = Source::default();
    for interface in model.interfaces.values() {
        let Some(id) = interface.id.map(usize::from) else {
            continue;
        };
        if interface.extended_attributes.get("LegacyNamespace") == Some(namespace.name) {
            let name = Literal(interface.name);
            interfaces.append(&rust!("($name, interface_object_accessor::<$id>),"));
        }
    }
    let interfaces = if interfaces.is_empty() {
        rust!("interfaces: &[],")
    } else {
        rust! {r#"
            interfaces: &[
                $interfaces
            ],
        "#}
    };
    rust! {r#"
        static $constant: NamespaceDefinition = NamespaceDefinition {
            initialize: super::$module::initialize_namespace,
            $interfaces
        };
    "#}
}

fn interface_definition(interface: &Interface<'_>, constant: &Ident, module: &Ident) -> Result<Source, String> {
    let attributes = &interface.extended_attributes;
    if attributes.contains("Global") || attributes.contains("LegacyFactoryFunction") {
        return Err(format!(
            "{} requires a global or legacy factory binding",
            interface.name
        ));
    }

    let name = Literal(interface.name);
    let qualified = match attributes.get("LegacyNamespace") {
        Some(namespace) => format!("{namespace}.{}", interface.name),
        None => interface.name.to_owned(),
    };
    let namespaced_name = Literal(&qualified);
    let metadata = Ident::new(format!("{constant}_METADATA"));
    let prototype = Ident::new(format!("{constant}_PROTOTYPE_HOST_CLASS"));
    let constructor = Ident::new(format!("{constant}_CONSTRUCTOR_HOST_CLASS"));
    let immutable = Expr::new(matches!(interface.name, "WorkerGlobalScope" | "EventTarget").to_string());
    let construct = if interface
        .members
        .iter()
        .any(|usage| matches!(usage.member.kind, MemberKind::Constructor { .. }))
    {
        Expr::new(format!("Some(super::{module}::interface_object_construct_steps)"))
    } else {
        Expr::new("None")
    };
    let unforgeable = if interface
        .members
        .iter()
        .any(|usage| usage.extended_attributes.contains("LegacyUnforgeable"))
    {
        Expr::new(format!("Some(super::{module}::define_unforgeable_members)"))
    } else {
        Expr::new("None")
    };
    Ok(rust! {r#"
        static $metadata: InterfaceObjectMetadata = InterfaceObjectMetadata {
            namespaced_name: $namespaced_name,
            construct: $construct,
        };
        static $prototype: JSHostClass =
            interface_prototype_object_host_class($name, $immutable);
        static $constructor: JSHostClass =
            interface_object_host_class($name, &$metadata);
        static $constant: InterfaceDefinition = InterfaceDefinition {
            name: $name,
            prototype_host_class: &$prototype,
            constructor_host_class: &$constructor,
            initialize_prototype: super::$module::initialize_prototype,
            initialize_constructor: super::$module::initialize_constructor,
            create_named_properties_object: None,
            legacy_factory_function: None,
            define_unforgeable_members: $unforgeable,
        };
    "#})
}
