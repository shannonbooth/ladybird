/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::BTreeSet;

use indexmap::IndexMap;

use crate::emit::{Arguments, Expr, Ident, Literal, Source, rust};
use crate::resolve::{Interface, Model};
use crate::syntax::{DeclarationKind, ExtendedAttributes, MemberKind, Type, TypeKind};

pub(super) struct ReflectedAttributes<'m> {
    entries: IndexMap<(&'m str, &'m str), Entry<'m>>,
}

struct Entry<'m> {
    attributes: &'m ExtendedAttributes,
    function: &'static str,
}

fn reflection_function(owner: &str, ty: &Type, attributes: &ExtendedAttributes) -> Option<&'static str> {
    if !attributes.contains("Reflect") || !ty.extended_attributes.0.is_empty() {
        return None;
    }
    let has = |name| attributes.contains(name);
    let ordinary = attributes
        .0
        .iter()
        .all(|attr| matches!(attr.name.as_str(), "Reflect" | "CEReactions"));
    if ordinary && ty.nullable {
        if ty.is_named("Element") {
            return Some("element");
        }
        if let TypeKind::Parameterized { name, parameters } = &ty.kind
            && name == "FrozenArray"
            && let [element] = parameters.as_slice()
            && !element.nullable
            && element.is_named("Element")
        {
            return Some("elements");
        }
    }
    if ty.nullable && !has("Enumerated") && !(ty.is_named("DOMString") && ordinary) {
        return None;
    }
    if owner == "ElementInternals" && !(ty.nullable && ty.is_named("DOMString") && !has("Enumerated")) {
        return None;
    }
    for attr in &attributes.0 {
        let supported = match attr.name.as_str() {
            "CEReactions" | "Reflect" | "Unscopable" => true,
            "Enumerated" | "LegacyNullToEmptyString" => ty.is_named("DOMString") || ty.is_named("CSSOMString"),
            "URL" => ty.is_named("USVString"),
            "ReflectDefault" => ty.is_named("long") || ty.is_named("unsigned long"),
            "ReflectRange" | "ReflectPositive" | "ReflectPositiveWithFallback" => ty.is_named("unsigned long"),
            "ReflectNonNegative" => ty.is_named("long"),
            _ => false,
        };
        if !supported {
            return None;
        }
    }

    let TypeKind::Named(name) = &ty.kind else { return None };
    Some(match name.as_str() {
        "DOMString" | "CSSOMString" if has("Enumerated") && ty.nullable => "nullable_enumerated",
        "DOMString" | "CSSOMString" if has("Enumerated") => "enumerated",
        "DOMString" | "CSSOMString" if has("LegacyNullToEmptyString") => "string_treating_null_as_empty",
        "DOMString" if ty.nullable => "nullable_string",
        "DOMString" | "CSSOMString" => "string",
        "USVString" if has("URL") => "url",
        "USVString" => "usv_string",
        "boolean" => "boolean",
        "long" => "long",
        "unsigned long" => "unsigned_long",
        _ => return None,
    })
}

fn enumeration_name(name: &str) -> Ident {
    let mut result = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !result.is_empty() {
            result.push('_');
        }
        result.push(c.to_ascii_uppercase());
    }
    Ident::new(result)
}

impl<'m> ReflectedAttributes<'m> {
    pub(super) fn collect(model: &'m Model<'_>) -> Self {
        let mut entries = IndexMap::new();
        for interface in model.interfaces.values() {
            if interface.name != "ElementInternals"
                && !model
                    .inheritance_stack(interface)
                    .iter()
                    .any(|base| base.name == "Element")
            {
                continue;
            }
            for usage in &interface.members {
                let MemberKind::Attribute {
                    name,
                    ty,
                    readonly: false,
                    is_static: false,
                    ..
                } = &usage.member.kind
                else {
                    continue;
                };
                let attributes = &usage.extended_attributes;
                if let Some(function) = reflection_function(interface.name, &model.resolve_type(ty), attributes) {
                    entries.insert((interface.name, name.as_str()), Entry { attributes, function });
                }
            }
        }
        Self { entries }
    }

    pub(super) fn number(&self, interface: &Interface<'_>, name: &str) -> Result<usize, String> {
        self.entries
            .get_index_of(&(interface.name, name))
            .ok_or_else(|| format!("unsupported reflection on {}.{name}", interface.name))
    }

    pub(super) fn emit(&self, model: &Model<'_>) -> Result<Source, String> {
        let mut enumerations = BTreeSet::new();
        let mut entries = Source::default();
        for (number, (&(interface, name), entry)) in self.entries.iter().enumerate() {
            let attributes = entry.attributes;
            let function = Ident::new(entry.function);
            let target = if interface == "ElementInternals" {
                Expr::new("T::ElementInternals")
            } else {
                Expr::new(format!("T::Element(C::{interface})"))
            };
            let content = match attributes.get("Reflect") {
                Some(value) if !value.is_empty() => value.trim_matches('"').to_owned(),
                _ => name.to_ascii_lowercase(),
            };
            let mut args = vec![
                target,
                Expr::new(format!("{interface:?}")),
                Expr::new(format!("{name:?}")),
                Expr::new(format!("{content:?}")),
            ];
            if let Some(enumeration) = attributes.get("Enumerated") {
                enumerations.insert(enumeration);
                args.push(Expr::new(format!("&{}", enumeration_name(enumeration))));
            }
            let args = Arguments::new(args);
            let mut options = String::new();
            if let Some(value) = attributes.get("ReflectDefault") {
                let default = value
                    .parse::<i64>()
                    .map_err(|_| format!("invalid [ReflectDefault] on {interface}.{name}"))?;
                options.push_str(&format!(".with_default_value({default})"));
            }
            if let Some(range) = attributes.get("ReflectRange") {
                let error = || format!("invalid [ReflectRange] on {interface}.{name}");
                let (min, max) = range
                    .trim()
                    .strip_prefix('(')
                    .and_then(|s| s.strip_suffix(')'))
                    .and_then(|s| s.split_once(','))
                    .ok_or_else(error)?;
                let min = min.trim().parse::<u32>().map_err(|_| error())?;
                let max = max.trim().parse::<u32>().map_err(|_| error())?;
                options.push_str(&format!(".clamped_to_range({min}, {max})"));
            }
            if attributes.contains("ReflectNonNegative") {
                options.push_str(".limited_to_only_non_negative_numbers()");
            }
            if attributes.contains("ReflectPositive") {
                options.push_str(".limited_to_only_positive_numbers()");
            }
            if attributes.contains("ReflectPositiveWithFallback") {
                options.push_str(".limited_to_only_positive_numbers_with_fallback()");
            }
            if !attributes.contains("CEReactions") {
                options.push_str(".without_custom_element_reactions()");
            }
            if options.is_empty() {
                entries.append(&rust!("$number => R::$function$args,"));
            } else {
                let options = Expr::new(options);
                entries.append(&rust!("$number => R::$function$args$options,"));
            }
        }

        let mut constants = Source::default();
        for name in enumerations {
            let Some(declaration) = model.definitions.get(name).map(|d| d.declaration) else {
                return Err(format!("unknown [Enumerated] definition {name}"));
            };
            let DeclarationKind::Enumeration(values) = &declaration.kind else {
                return Err(format!("[Enumerated={name}] requires an enumeration"));
            };
            let constant = enumeration_name(name);
            let attributes = &declaration.extended_attributes;
            let missing = attributes.get("MissingValueDefault").unwrap_or("");
            let invalid = Literal(attributes.get("InvalidValueDefault").unwrap_or(missing));
            let missing = Literal(missing);
            let keywords = Expr::new(format!("&{values:?}"));
            constants.append(&rust! {r#"
                const $constant: ReflectedEnumeration = ReflectedEnumeration::new(
                    $keywords,
                    $missing,
                    $invalid,
                );
            "#});
        }
        Ok(rust! {r#"
            pub(crate) mod reflected_attributes {
                use crate::bindings::reflection::{
                    ReflectedAttribute as R, ReflectedEnumeration, ReflectedTarget as T, reflected_attributes,
                };
                use libweb_rust::dom::node_class::NodeClassId as C;

                $constants

                reflected_attributes! {
                    $entries
                }
            }
        "#})
    }
}

#[cfg(test)]
mod tests {
    use crate::bindings::Bindings;
    use crate::emit::interface::interface;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn reflected_attributes_are_numbered_across_both_implementations() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: r#"
                [MissingValueDefault=on] enum State { "on", "off" };
                interface Element {
                    [Reflect, Enumerated=State] attribute DOMString status;
                    [Reflect, ReflectRange=(1, 10)] attribute unsigned long count;
                };
                [ImplementedIn=Rust] interface ElementInternals {
                    [CEReactions, Reflect=aria-label] attribute DOMString? ariaLabel;
                };
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let bindings = Bindings::new(&model);
        let source = bindings.reflected_attributes().unwrap().into_string();
        assert!(source.contains("0 => R::enumerated("));
        assert_eq!(source.matches("\"on\"").count(), 3);
        assert!(source.contains(".clamped_to_range(1, 10)"));
        assert!(source.contains("2 => R::nullable_string("));
        assert!(source.contains("\"aria-label\""));
        let module = interface(&bindings.interface("ElementInternals").unwrap()).into_string();
        assert!(module.contains("define_reflected_attribute(vm, realm, prototype, 2)"));
        assert!(!module.contains("aria_label_getter"));
    }
}
