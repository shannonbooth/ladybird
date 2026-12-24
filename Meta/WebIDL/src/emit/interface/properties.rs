/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Interface, Property};
use crate::emit::{Arguments, Expr, Literal, Source, rust};
use crate::syntax::ExtendedAttributes;

#[derive(Default)]
pub struct Exposure {
    conditions: Vec<String>,
}

impl Exposure {
    pub fn new(
        interface_name: &str,
        interface: &ExtendedAttributes,
        name: &str,
        member: &ExtendedAttributes,
    ) -> Result<Self, String> {
        let mut conditions = Vec::new();
        if member.contains("SecureContext") {
            conditions.push("Condition::SecureContext".to_owned());
        }
        if let Some(exposure) = member.get("Exposed") {
            match exposure.replace(' ', "").as_str() {
                "Window" => conditions.push("Condition::Window".to_owned()),
                "(Window,Worker)" => conditions.push("Condition::WindowOrWorker".to_owned()),
                "DedicatedWorker" => conditions.push("Condition::DedicatedWorker".to_owned()),
                value if interface.get("Exposed").is_some_and(|s| s.replace(' ', "") == value) => {}
                _ => return Err(format!("unsupported member exposure [Exposed={exposure}]")),
            }
        }
        if let Some(mode) = member.get("NavigatorCompatibilityMode") {
            if !matches!(mode, "Chrome" | "Gecko" | "WebKit") {
                return Err(format!("unknown navigator compatibility mode {mode}"));
            }
            conditions.push(format!(
                "Condition::CompatibilityMode(interface::NavigatorCompatibilityMode::{mode})"
            ));
        }
        if member.contains("Experimental") {
            let key = format!("{interface_name}.{name}");
            conditions.push(format!("Condition::Experimental({key:?})"));
        }
        Ok(Self { conditions })
    }

    fn table_entry(&self, property: Expr) -> Source {
        if self.conditions.is_empty() {
            return rust!("$property,");
        }
        let conditions = Expr::new(self.conditions.join(", "));
        rust!("$property.when(&[$conditions]),")
    }

    pub(crate) fn guard(&self, definition: Source) -> Source {
        if self.conditions.is_empty() {
            return definition;
        }
        let checks = Expr::new(
            self.conditions
                .iter()
                .map(|condition| format!("{condition}.is_satisfied(realm)"))
                .collect::<Vec<_>>()
                .join(" && "),
        );
        rust! {r#"
            if $checks {
                $definition
            }
        "#}
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Site {
    Prototype,
    Global,
    Unforgeable,
    Constructor,
    Namespace,
}

impl Site {
    fn target(self) -> Expr {
        match self {
            Self::Prototype | Self::Unforgeable => Expr::new("prototype"),
            Self::Global => Expr::new("instance"),
            Self::Constructor => Expr::new("constructor"),
            Self::Namespace => Expr::new("object"),
        }
    }

    fn includes(self, unforgeable: bool, is_static: bool) -> bool {
        if is_static {
            return self == Self::Constructor;
        }
        self != Self::Constructor && unforgeable == (self == Self::Unforgeable)
    }
}

fn flush_properties(output: &mut Source, target: &Expr, properties: &mut Source) {
    if properties.is_empty() {
        return;
    }
    let entries = std::mem::take(properties);
    rust! {output, r#"
        Property::define(vm, realm, $target, const { &[
            $entries
        ] });
    "#}
}

// https://webidl.spec.whatwg.org/#define-the-attributes
pub(super) fn define_the_attributes(interface: &Interface<'_>, site: Site) -> Source {
    let target = site.target();
    let mut attributes = Source::default();
    let mut entries = Source::default();

    // 1. For each attribute attr of attributes:
    for property in &interface.properties {
        if let Property::UnimplementedAttribute { name } = property {
            if matches!(site, Site::Prototype | Site::Global) {
                let name = Literal(name);
                flush_properties(&mut attributes, &target, &mut entries);
                rust!(
                    attributes,
                    "interface::define_unimplemented_property(vm, $target, $name);"
                );
            }
            continue;
        }
        if let Property::ReflectedAttribute { number, .. } = property {
            if site == Site::Prototype {
                flush_properties(&mut attributes, &target, &mut entries);
                rust! {attributes, r#"
                    crate::bindings::reflection::define_reflected_attribute(vm, realm, prototype, $number);
                "#}
            }
            continue;
        }
        let Property::Attribute {
            name,
            is_static,
            getter,
            setter,
            observable_array,
            layout,
        } = property
        else {
            continue;
        };
        if !site.includes(layout.unforgeable, *is_static) {
            continue;
        }

        //     1. If attr is not exposed in realm, then continue.
        //     2. Let getter be the result of creating an attribute getter given attr, definition, and realm.
        let getter = interface.native(getter);

        //     3. Let setter be the result of creating an attribute setter given attr, definition, and realm.
        //     Note: the algorithm to create an attribute setter returns undefined if attr is read only.
        let setter = match setter {
            Some(setter) => interface.native(setter),
            None => Expr::new("None"),
        };

        //     4. Let configurable be false if attr is unforgeable and true otherwise.
        //     5. Let desc be the PropertyDescriptor{[[Getter]]: getter, [[Setter]]: setter, [[Enumerable]]: true,
        //        [[Configurable]]: configurable}.
        //     6. Let id be attr’s identifier.
        let direct = layout.direct_getter.as_ref().filter(|_| !is_static);
        let mut args = vec![Expr::new("vm"), Expr::new("realm"), target.clone()];
        if site == Site::Unforgeable {
            args.push(Expr::new("INTERFACE_NAME"));
        }
        args.push(Expr::new(format!("{name:?}")));

        //     7. Perform ! DefinePropertyOrThrow(target, id, desc).
        let mut definition = if site == Site::Unforgeable {
            args.extend([getter, setter, Expr::new(layout.cached_attribute.to_string())]);
            args.push(match direct {
                Some(direct) => Expr::new(format!("Some(&*{})", direct.descriptor)),
                None => Expr::new("None"),
            });
            let arguments = Arguments::new(args);
            rust!("crate::bindings::intrinsics::define_unforgeable_attribute$arguments;")
        } else if let Some(direct) = direct {
            args.extend([Expr::new(format!("|| ({getter}, &*{})", direct.descriptor)), setter]);
            let arguments = Arguments::new(args);
            rust!("interface::define_direct_getter_attribute$arguments;")
        } else if matches!(site, Site::Prototype | Site::Global) && layout.cached_accessor {
            args.push(getter);
            let arguments = Arguments::new(args);
            rust!("interface::define_cached_attribute$arguments;")
        } else {
            if observable_array.is_none() {
                let property = Expr::new(format!("Property::attribute({name:?}, {getter}, {setter})"));
                entries.append(&layout.exposure.table_entry(property));
                continue;
            }
            args.extend([getter, setter]);
            let arguments = Arguments::new(args);
            rust!("interface::define_attribute$arguments;")
        };
        //     8. If attr’s type is an observable array type with type argument T, then set target’s backing
        //               observable array exotic object for attr to the result of creating an observable array exotic
        //               object in realm, given T, attr’s set an indexed value algorithm, and attr’s delete an indexed
        //               value algorithm.
        if let Some(array) = observable_array {
            rust!(definition, "$array::backing_array(vm, realm, $target);");
        }
        flush_properties(&mut attributes, &target, &mut entries);
        attributes.append(&layout.exposure.guard(definition));
    }

    flush_properties(&mut attributes, &target, &mut entries);
    if site == Site::Prototype && interface.idl.name == "CSSStyleProperties" {
        rust! {attributes, r#"
            Implementation::define_property_accessors(vm, realm, prototype, property_getter, property_setter);
        "#}
    }
    attributes
}

// https://webidl.spec.whatwg.org/#define-the-operations
pub(super) fn define_the_operations(interface: &Interface<'_>, site: Site) -> Source {
    let target = site.target();
    let mut operations = Source::default();
    let mut entries = Source::default();
    let mut unimplemented = Source::default();

    // 1. For each operation op of operations:
    for property in &interface.properties {
        if let Property::UnimplementedOperation { name } = property {
            if matches!(site, Site::Prototype | Site::Global) {
                let name = Literal(name);
                rust!(
                    unimplemented,
                    "interface::define_unimplemented_property(vm, $target, $name);"
                );
            }
            continue;
        }
        let Property::Operation {
            name,
            is_static,
            function,
            returns_values_of_other_worlds,
            length,
            layout,
        } = property
        else {
            continue;
        };
        if !site.includes(layout.unforgeable, *is_static) {
            continue;
        }

        //     1. If op is not exposed in realm, then continue.
        //     2. Let method be the result of creating an operation function given op, definition, and realm.
        let method = if *returns_values_of_other_worlds {
            Expr::new(format!("libjs_rust::api::raw_native!({function})"))
        } else {
            interface.native(function)
        };

        //     3. Let modifiable be false if op is unforgeable and true otherwise.
        //     4. Let desc be the PropertyDescriptor{[[Value]]: method, [[Writable]]: modifiable, [[Enumerable]]: true,
        //        [[Configurable]]: modifiable}.
        //     5. Let id be op’s identifier.
        let mut args = vec![
            Expr::new("vm"),
            Expr::new("realm"),
            target.clone(),
            Expr::new(format!("{name:?}")),
            method.clone(),
        ];

        //     6. Perform ! DefinePropertyOrThrow(target, id, desc).
        let definition = if site == Site::Unforgeable {
            args.insert(3, Expr::new("INTERFACE_NAME"));
            args.push(Expr::new(length.to_string()));
            let arguments = Arguments::new(args);
            rust!("interface::define_unforgeable_operation$arguments;")
        } else if site == Site::Prototype
            && let Some(direct) = layout.direct_getter.as_ref()
        {
            args.push(Expr::new(format!("&*{}", direct.descriptor)));
            let arguments = Arguments::new(args);
            rust!("interface::define_direct_getter_operation$arguments;")
        } else {
            let property = Expr::new(format!("Property::operation({name:?}, {method}, {length})"));
            entries.append(&layout.exposure.table_entry(property));
            continue;
        };
        flush_properties(&mut operations, &target, &mut entries);
        operations.append(&layout.exposure.guard(definition));
    }
    flush_properties(&mut operations, &target, &mut entries);
    operations.append(&unimplemented);
    operations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::Module;

    fn attributes(list: &str) -> ExtendedAttributes {
        let module = Module::fixture("Test/Example.idl", format!("[{list}] interface Example {{}};")).unwrap();
        module.declarations.into_iter().next().unwrap().extended_attributes
    }

    #[test]
    fn exposure_combines_realm_mode_and_experimental_checks_in_order() {
        let owner = attributes("Exposed=*");
        let member = attributes("Exposed=Window, Experimental, SecureContext, NavigatorCompatibilityMode=WebKit");
        let exposure = Exposure::new("Example", &owner, "value", &member).unwrap();
        let code = exposure.guard(rust!("install();")).into_string();
        let secure = code.find("Condition::SecureContext.is_satisfied(realm)").unwrap();
        let window = code.find("Condition::Window.is_satisfied(realm)").unwrap();
        let mode = code.find("NavigatorCompatibilityMode::WebKit").unwrap();
        let experimental = code
            .find(r#"Condition::Experimental("Example.value").is_satisfied(realm)"#)
            .unwrap();
        let property = code.find("install();").unwrap();
        assert!(secure < window && window < mode && mode < experimental && experimental < property);
    }

    #[test]
    fn exposure_rejects_an_unsupported_subset_but_allows_the_declaring_interfaces_exposure() {
        let worker = attributes("Exposed=Worker");
        assert!(Exposure::new("Example", &attributes("Exposed=*"), "value", &worker).is_err());
        let exposure = Exposure::new("Example", &worker, "value", &worker).unwrap();
        assert_eq!(exposure.guard(rust!("install();")).as_str(), "install();\n");
    }
}
