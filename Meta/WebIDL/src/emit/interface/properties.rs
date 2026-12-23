/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashSet;

use super::{Interface, Property};
use crate::emit::{Arguments, Expr, Ident, Literal, Source, rust};
use crate::syntax::ExtendedAttributes;

#[derive(Default)]
pub struct Exposure {
    secure_context: bool,
    realm: Option<Realm>,
    compatibility_mode: Option<Ident>,
    experimental: bool,
}

enum Realm {
    Window,
    WindowOrWorker,
    DedicatedWorker,
}

impl Exposure {
    pub fn new(interface: &ExtendedAttributes, member: &ExtendedAttributes) -> Result<Self, String> {
        let realm = if let Some(exposure) = member.get("Exposed") {
            match exposure.replace(' ', "").as_str() {
                "Window" => Some(Realm::Window),
                "(Window,Worker)" => Some(Realm::WindowOrWorker),
                "DedicatedWorker" => Some(Realm::DedicatedWorker),
                value if interface.get("Exposed").is_some_and(|s| s.replace(' ', "") == value) => None,
                _ => return Err(format!("unsupported member exposure [Exposed={exposure}]")),
            }
        } else {
            None
        };
        let compatibility_mode = match member.get("NavigatorCompatibilityMode") {
            Some(mode @ ("Chrome" | "Gecko" | "WebKit")) => Some(Ident::new(mode)),
            Some(mode) => return Err(format!("unknown navigator compatibility mode {mode}")),
            None => None,
        };
        Ok(Self {
            secure_context: member.contains("SecureContext"),
            realm,
            compatibility_mode,
            experimental: member.contains("Experimental"),
        })
    }

    pub(crate) fn guard(&self, interface: &str, member: &str, definition: Source) -> Source {
        let mut conditions = Vec::new();
        if self.secure_context {
            conditions.push(Expr::new("interface::realm_is_secure_context(realm)"));
        }
        if let Some(realm) = &self.realm {
            conditions.push(Expr::new(match realm {
                Realm::Window => "interface::realm_is_window(realm)",
                Realm::WindowOrWorker => {
                    "crate::bindings::global_object::window_or_worker_global_scope_from_global_object(realm.global_object()).is_some()"
                }
                Realm::DedicatedWorker => "crate::bindings::global_object::is_dedicated_worker_global_scope(realm.global_object())",
            }));
        }
        if let Some(mode) = &self.compatibility_mode {
            conditions.push(Expr::new(format!(
                "interface::navigator_compatibility_mode_is(interface::NavigatorCompatibilityMode::{mode})"
            )));
        }
        if self.experimental {
            let name = format!("{interface}.{member}");
            conditions.push(Expr::new(format!(
                "interface::realm_exposes_experimental_member(realm, {name:?})"
            )));
        }
        let Some((first, rest)) = conditions.split_first() else {
            return definition;
        };
        if rest.is_empty() {
            return rust! {r#"
                if $first {
                    $definition
                }
            "#};
        }
        let mut others = Source::default();
        for condition in rest {
            others.append(&rust!("&& $condition"));
        }
        rust! {r#"
            if $first
                $others
            {
                $definition
            }
        "#}
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Site {
    Prototype,
    Unforgeable,
    Constructor,
    Namespace,
}

pub(super) struct Registrations {
    pub attributes: Source,
    pub operations: Source,
}

pub(super) fn registrations(interface: &Interface<'_>, site: Site) -> Registrations {
    let target = match site {
        Site::Prototype | Site::Unforgeable => Expr::new("prototype"),
        Site::Constructor => Expr::new("constructor"),
        Site::Namespace => Expr::new("object"),
    };
    let mut attributes = Source::default();
    let mut operations = Source::default();
    let mut operation_names = HashSet::new();
    let mut unimplemented = Vec::new();
    for property in &interface.properties {
        match property {
            Property::Constant { .. } => continue,
            Property::UnimplementedAttribute { .. } | Property::UnimplementedOperation { .. }
                if site != Site::Prototype =>
            {
                continue;
            }
            Property::Attribute { is_static, .. } | Property::Operation { is_static, .. }
                if *is_static != (site == Site::Constructor) =>
            {
                continue;
            }
            Property::Attribute {
                name, is_static: false, ..
            }
            | Property::Operation {
                name, is_static: false, ..
            } if interface.layout.unforgeable.contains(*name) != (site == Site::Unforgeable) => {
                continue;
            }
            Property::Reflected { number } => {
                if site == Site::Prototype {
                    attributes.append(&rust!(
                        "crate::bindings::reflection::define_reflected_attribute(vm, realm, prototype, $number);"
                    ));
                }
            }
            Property::UnimplementedAttribute { name } => {
                let name = Literal(name);
                attributes.append(&rust!(
                    "interface::define_unimplemented_property(vm, prototype, $name);"
                ));
            }
            Property::UnimplementedOperation { name } => unimplemented.push(*name),
            Property::Attribute {
                name,
                getter,
                setter,
                exposure,
                ..
            } => {
                let setter = match setter {
                    Some(setter) => Expr::new(format!("web_native!({setter})")),
                    None => Expr::new("None"),
                };
                let direct = interface
                    .layout
                    .direct_getters
                    .get(*name)
                    .filter(|_| site != Site::Constructor);
                let mut args = vec![Expr::new("vm"), Expr::new("realm"), target.clone()];
                if site == Site::Unforgeable {
                    args.push(Expr::new("INTERFACE_NAME"));
                }
                args.push(Expr::new(format!("{name:?}")));
                let native = Expr::new(format!("web_native!({getter})"));
                let definition = if site == Site::Unforgeable {
                    args.extend([
                        native,
                        setter,
                        Expr::new(interface.layout.cached_attributes.contains(*name).to_string()),
                    ]);
                    args.push(match direct {
                        Some(direct) => Expr::new(format!("Some(&*{})", direct.descriptor)),
                        None => Expr::new("None"),
                    });
                    let arguments = Arguments::new(args);
                    rust!("crate::bindings::intrinsics::define_unforgeable_attribute$arguments;")
                } else if let Some(direct) = direct {
                    args.extend([Expr::new(format!("|| ({native}, &*{})", direct.descriptor)), setter]);
                    let arguments = Arguments::new(args);
                    rust!("interface::define_direct_getter_attribute$arguments;")
                } else if site == Site::Prototype && interface.layout.cached_accessors.contains(*name) {
                    args.push(native);
                    let arguments = Arguments::new(args);
                    rust!("interface::define_cached_attribute$arguments;")
                } else {
                    args.extend([native, setter]);
                    let arguments = Arguments::new(args);
                    rust!("interface::define_attribute$arguments;")
                };
                if site == Site::Unforgeable {
                    attributes.append(&definition);
                } else {
                    attributes.append(&exposure.guard(interface.name, name, definition));
                }
            }
            Property::Operation {
                name,
                function,
                length,
                exposure,
                ..
            } => {
                operation_names.insert(*name);
                let mut args = vec![
                    Expr::new("vm"),
                    Expr::new("realm"),
                    target.clone(),
                    Expr::new(format!("{name:?}")),
                    Expr::new(format!("web_native!({function})")),
                ];
                if site == Site::Unforgeable {
                    args.push(Expr::new(length.to_string()));
                    let arguments = Arguments::new(args);
                    operations.append(&rust!("interface::define_unforgeable_operation$arguments;"));
                    continue;
                }
                let definition = if site == Site::Prototype
                    && let Some(direct) = interface.layout.direct_getters.get(*name)
                {
                    args.push(Expr::new(format!("&*{}", direct.descriptor)));
                    let arguments = Arguments::new(args);
                    rust!("interface::define_direct_getter_operation$arguments;")
                } else {
                    args.push(Expr::new(length.to_string()));
                    let arguments = Arguments::new(args);
                    rust!("interface::define_operation$arguments;")
                };
                operations.append(&exposure.guard(interface.name, name, definition));
            }
        }
    }

    if site == Site::Prototype && interface.name == "CSSStyleProperties" {
        attributes.append(&rust! {r#"
            Implementation::define_property_accessors(vm, realm, prototype, property_getter, property_setter);
        "#});
    }

    // NB: Record an operation once, and only if all of its overloads are marked [FIXME].
    for name in unimplemented {
        if operation_names.insert(name) {
            let name = Literal(name);
            operations.append(&rust!(
                "interface::define_unimplemented_property(vm, prototype, $name);"
            ));
        }
    }
    Registrations { attributes, operations }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn attributes(list: &str) -> ExtendedAttributes {
        let module = Module::parse(SourceFile {
            path: "Test/Example.idl".into(),
            text: format!("[{list}] interface Example {{}};"),
        })
        .unwrap();
        module.declarations.into_iter().next().unwrap().extended_attributes
    }

    #[test]
    fn exposure_combines_realm_mode_and_experimental_checks_in_order() {
        let owner = attributes("Exposed=*");
        let member = attributes("Exposed=Window, Experimental, SecureContext, NavigatorCompatibilityMode=WebKit");
        let exposure = Exposure::new(&owner, &member).unwrap();
        let code = exposure.guard("Example", "value", rust!("install();")).into_string();
        let secure = code.find("realm_is_secure_context(realm)").unwrap();
        let window = code.find("realm_is_window(realm)").unwrap();
        let mode = code.find("NavigatorCompatibilityMode::WebKit").unwrap();
        let experimental = code
            .find(r#"realm_exposes_experimental_member(realm, "Example.value")"#)
            .unwrap();
        let property = code.find("install();").unwrap();
        assert!(secure < window && window < mode && mode < experimental && experimental < property);
    }

    #[test]
    fn exposure_rejects_an_unsupported_subset_but_allows_the_declaring_interfaces_exposure() {
        let worker = attributes("Exposed=Worker");
        assert!(Exposure::new(&attributes("Exposed=*"), &worker).is_err());
        let exposure = Exposure::new(&worker, &worker).unwrap();
        assert_eq!(
            exposure.guard("Example", "value", rust!("install();")).as_str(),
            "install();\n"
        );
    }
}
