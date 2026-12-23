/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::interface_id;
use crate::emit::{Expr, Ident, Literal, Source, rust};
use crate::names::module_name;
use crate::resolve::{Interface, Model};
use crate::syntax::InterfaceKind;

const GLOBAL_INTERFACE_ORDER: &[&str] = &[
    "Window",
    "DedicatedWorkerGlobalScope",
    "SharedWorkerGlobalScope",
    "ServiceWorkerGlobalScope",
    "AudioWorkletGlobalScope",
];

struct Global<'a> {
    interface: &'a str,
    id: usize,
    names: Vec<&'a str>,
    entries: Source,
    count: usize,
}

impl Global<'_> {
    fn install(&mut self, id: usize, name: &str, accessor: &str) {
        let name = Literal(name);
        let accessor = Ident::new(accessor);
        self.entries.append(&rust! {r#"
            ExposedInterface {
                name: $name,
                accessor: $accessor::<$id>,
                conditions: &INTERFACE_EXPOSURES[$id].conditions,
            },
        "#});
        self.count += 1;
    }
}

fn identifiers(value: &str) -> impl Iterator<Item = &str> {
    value
        .strip_prefix('(')
        .and_then(|list| list.strip_suffix(')'))
        .unwrap_or(value)
        .split(',')
        .map(str::trim)
}

// https://webidl.spec.whatwg.org/#dfn-exposure-set
fn exposure_set<'a>(c: &'a Interface<'_>) -> Result<Vec<&'a str>, String> {
    // 1. Assert: C is an interface, callback interface, namespace, interface member, interface mixin member, or
    //    namespace member.
    // 2. Let H be C’s host interface if C is an interface mixin member, or null otherwise.
    // 3. If C is an interface member, interface mixin member, or namespace member, then:
    //     1. If the [Exposed] extended attribute is specified on C, return the exposure set intersection of C and H.
    //     2. Set C to the interface, partial interface, interface mixin, partial interface mixin, namespace, or
    //        partial namespace C is declared on.
    // 4. If C is a partial interface, partial interface mixin, or partial namespace, then:
    //     1. If the [Exposed] extended attribute is specified on C, return the exposure set intersection of C and H.
    //     2. Set C to the original interface, interface mixin, or namespace definition of C.
    // 5. If C is an interface mixin, then:
    //     1. Assert: H is not null.
    //     2. If the [Exposed] extended attribute is specified on C, return the exposure set intersection of C and H.
    //     3. Set C to H.
    // NB: Intrinsic definitions always refer to the original interface or namespace.

    // 6. Assert: C is an interface, callback interface or namespace.
    debug_assert!(matches!(
        c.kind,
        InterfaceKind::Interface | InterfaceKind::CallbackInterface | InterfaceKind::Namespace
    ));

    // 7. Assert: The [Exposed] extended attribute is specified on C.
    let exposed = c
        .extended_attributes
        .get("Exposed")
        .ok_or_else(|| format!("{} requires [Exposed]", c.name))?;

    // 8. Return C’s own exposure set.
    Ok(identifiers(exposed).collect())
}

pub(super) fn exposure_tables(model: &Model<'_>) -> Result<Source, String> {
    let mut globals = Vec::new();
    for interface in model.interfaces.values() {
        let Some(names) = interface.extended_attributes.get("Global") else {
            continue;
        };
        globals.push(Global {
            interface: interface.name,
            id: interface_id(model, interface.name)?,
            names: identifiers(names).collect(),
            entries: Source::default(),
            count: 0,
        });
    }
    globals.sort_by_key(|global| {
        GLOBAL_INTERFACE_ORDER
            .iter()
            .position(|name| *name == global.interface)
            .unwrap_or(usize::MAX)
    });

    // Web::Bindings::InterfaceName::Unknown is zero.
    let mut exposures = rust! {r#"
        InterfaceExposure {
            globals: &[],
            conditions: ExposureConditions {
                secure_context: false,
                experimental_name: None,
                navigator_compatibility_mode: None,
            },
        },
    "#};
    let mut count = 1;
    for interface in model.interfaces.values() {
        let Some(id) = interface.id.map(usize::from) else {
            continue;
        };
        let attributes = &interface.extended_attributes;
        let exposure = exposure_set(interface)?;
        for candidate in &exposure {
            if !matches!(*candidate, "*" | "Nobody" | "LayoutWorklet" | "PaintWorklet")
                && !globals.iter().any(|global| global.names.contains(candidate))
            {
                return Err(format!("{} has unknown [Exposed] name {candidate}", interface.name));
            }
        }

        let mut ids = Vec::new();
        for global in &mut globals {
            if !exposure.contains(&"*") && !global.names.iter().any(|name| exposure.contains(name)) {
                continue;
            }
            ids.push(global.id.to_string());
            if interface.kind == InterfaceKind::Namespace {
                global.install(id, interface.name, "namespace_object_accessor");
                continue;
            }
            if attributes.contains("LegacyNamespace") || attributes.contains("LegacyNoInterfaceObject") {
                continue;
            }
            global.install(id, interface.name, "interface_object_accessor");
            if global.interface == "Window"
                && let Some(alias) = attributes.get("LegacyWindowAlias")
            {
                for name in identifiers(alias) {
                    global.install(id, name, "interface_object_accessor");
                }
            }
            if let Some(factory) = attributes.get("LegacyFactoryFunction") {
                let name = factory.split_once('(').map_or(factory, |(name, _)| name.trim());
                global.install(id, name, "legacy_factory_function_accessor");
            }
        }

        let ids = Expr::new(format!("&[{}]", ids.join(", ")));
        let secure = Expr::new(attributes.contains("SecureContext").to_string());
        let experimental = if attributes.contains("Experimental") {
            Expr::new(format!("Some({:?})", interface.name))
        } else {
            Expr::new("None")
        };
        let mode = match attributes.get("NavigatorCompatibilityMode") {
            Some(mode @ ("Chrome" | "Gecko" | "WebKit")) => {
                Expr::new(format!("Some(NavigatorCompatibilityMode::{mode})"))
            }
            Some(mode) => {
                return Err(format!(
                    "{} has unknown navigator compatibility mode {mode}",
                    interface.name
                ));
            }
            None => Expr::new("None"),
        };
        exposures.append(&rust! {r#"
            InterfaceExposure {
                globals: $ids,
                conditions: ExposureConditions {
                    secure_context: $secure,
                    experimental_name: $experimental,
                    navigator_compatibility_mode: $mode,
                },
            },
        "#});
        count += 1;
    }

    let mut tables = Source::default();
    let mut initialize = Source::default();
    for global in globals {
        let id = global.id;
        let stem = global.interface.strip_suffix("GlobalScope").unwrap_or(global.interface);
        let table = Ident::new(format!("{}_EXPOSED_INTERFACES", module_name(stem).to_ascii_uppercase()));
        let length = global.count;
        let entries = global.entries;
        tables.append(&rust! {r#"
            static $table: [ExposedInterface; $length] = [
                $entries
            ];
        "#});
        tables.newline();
        let module = Ident::new(module_name(global.interface));
        if model.interfaces[global.interface].implemented_in_rust() {
            initialize.append(&rust!(
                "$id => super::$module::initialize_global_object(vm, realm, global, &$table),"
            ));
        } else {
            let initializer = Ident::new(format!("initialize_{module}_global_object"));
            initialize.append(&rust!("$id => $initializer(vm, realm, global),"));
        }
    }
    let window = interface_id(model, "Window")?;
    let css_style_sheet = interface_id(model, "CSSStyleSheet")?;
    Ok(rust! {r#"
        pub(crate) static INTERFACE_EXPOSURES: [InterfaceExposure; $count] = [
            $exposures
        ];

        $tables
        pub(crate) const WINDOW_INTERFACE_NAME: u16 = $window;
        pub(crate) const CSS_STYLE_SHEET_INTERFACE_NAME: u16 = $css_style_sheet;

        pub(crate) fn initialize_global_object(vm: &Vm, realm: Gc<Realm>, global: Gc<Object>, interface_name: u16) {
            match interface_name {
                $initialize
                _ => unreachable!("the interface is that of a global"),
            }
        }
    "#})
}
