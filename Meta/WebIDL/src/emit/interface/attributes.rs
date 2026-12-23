/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::emit::Literal;
use crate::emit::argument::{self, setter_value};
use crate::emit::member::{Accessor, Getter, Setter, attribute_getter, attribute_setter};
use crate::names::implementation_path;
use crate::types::UseSite;

fn first_descriptor_alias<'a>(receiver: &resolve::Interface<'a>, usage: &MemberUse<'_>) -> Option<&'a str> {
    let attributes = &usage.extended_attributes;
    attributes.get("AttributeCallbackName")?;
    let method = attributes.get("ImplementedAs")?;
    let mut first = None;
    let mut count = 0;
    for member in receiver
        .members
        .iter()
        .filter(|member| member.extended_attributes.get("ImplementedAs") == Some(method))
    {
        let MemberKind::Attribute {
            name,
            ty,
            readonly: false,
            inherit: false,
            is_static: false,
            stringifier: false,
        } = &member.member.kind
        else {
            return None;
        };
        let other = &member.extended_attributes;
        if !ty.is_named("CSSOMString")
            || ty.nullable
            || !ty.extended_attributes.0.is_empty()
            || !other.contains("AttributeCallbackName")
            || other.contains("LegacyNullToEmptyString") != attributes.contains("LegacyNullToEmptyString")
            || check_attributes(
                other,
                &["AttributeCallbackName", "ImplementedAs", "LegacyNullToEmptyString"],
            )
            .is_err()
        {
            return None;
        }
        first.get_or_insert(name.as_str());
        count += 1;
    }
    first.filter(|_| count > 1)
}

impl<'a> Bindings<'a> {
    pub(super) fn attribute(&self, usage: &MemberUse<'a>, output: &mut Interface<'a>) -> Result<(), String> {
        let receiver = output.idl;
        let attributes = &usage.extended_attributes;
        let MemberKind::Attribute {
            name,
            ty,
            readonly,
            inherit,
            is_static,
            stringifier: _,
        } = &usage.member.kind
        else {
            unreachable!()
        };
        if attributes.contains("Reflect") {
            let number = reflect::reflected_attribute_number(self.model, receiver, usage)?;
            output.properties.push(Property::ReflectedAttribute {
                name,
                layout: layout::property_layout(self.model, receiver, usage)?,
                number,
            });
            return Ok(());
        }
        check_attributes(
            attributes,
            &[
                "ImplementedAs",
                "SameObject",
                "NewObject",
                "ReturnsJSValue",
                "NeedsCallerRealm",
                "SecureContext",
                "Experimental",
                "Exposed",
                "NavigatorCompatibilityMode",
                "AttributeCallbackName",
                "Unscopable",
                "LegacyUnforgeable",
                "DirectGetter",
                "CachedAccessor",
                "CachedAttribute",
                "LegacyLenientSetter",
                "LegacyLenientThis",
                "PutForwards",
                "Replaceable",
                "Clamp",
                "EnforceRange",
                "LegacyNullToEmptyString",
                "CEReactions",
            ],
        )?;
        let target = member_target(receiver, attributes, name, *is_static);
        let target = if let Some(value) = attributes.get("LegacyLenientThis") {
            if !value.is_empty() || !target.is_instance() {
                return Err("[LegacyLenientThis] takes no arguments and requires a regular attribute".into());
            }
            Target::LegacyLenientThis {
                name,
                needs_caller_realm: attributes.contains("NeedsCallerRealm"),
            }
        } else {
            target
        };
        let method = method_name(attributes, name)?;
        if !target.is_instance() && !*readonly {
            return Err("writable static attribute".into());
        }
        let identifier = rust_identifier(name);
        let callback = attributes
            .get("AttributeCallbackName")
            .unwrap_or_else(|| stem(&identifier));
        if !callback.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !callback.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(format!("invalid attribute callback name {callback:?}"));
        }
        let getter = Ident::new(format!("{callback}_getter"));

        let resolved = self.model.resolve_type(ty);
        let mut observable_array = None;
        let (get, set) = if let Some(element) = resolved.observable_array_element() {
            if *inherit || !target.is_instance() {
                return Err("ObservableArray requires a regular attribute with its own backing list".into());
            }
            let array = Ident::new(format!(
                "{}ObservableArray",
                crate::names::enumeration_variant(callback)?
            ));
            output.append_native(&self.observable_array(&array, name, element)?);
            observable_array = Some(array.clone());
            let set = if *readonly {
                self.setter(usage, target, &method)?
            } else {
                Some(Setter::ObservableArray(array.clone()))
            };
            (Getter::ObservableArray(array), set)
        } else if resolved.is_event_handler() {
            if *readonly || !name.starts_with("on") {
                return Err("invalid event handler attribute".into());
            }
            check_attributes(
                attributes,
                &[
                    "ImplementedAs",
                    "SecureContext",
                    "Experimental",
                    "Exposed",
                    "LegacyLenientThis",
                ],
            )?;

            let custom = attributes
                .contains("ImplementedAs")
                .then(|| Path::new(format!("Implementation::{method}")));

            (Getter::EventHandler, Some(Setter::EventHandler(custom)))
        } else {
            let result = self.result(receiver, usage, ty)?;
            let get = if *inherit {
                let (object, method) = self.inherited_getter(receiver, name)?;
                Getter::Inherited(object, method, result)
            } else {
                Getter::Method(Path::new(format!("Implementation::{method}")), result)
            };
            (get, self.setter(usage, target, &method)?)
        };
        let setter = if let Some(first) = first_descriptor_alias(receiver, usage) {
            let shared_getter = Ident::new(format!("shared_{}_getter", stem(&method)));
            let shared_setter = Ident::new(format!("shared_{}_setter", stem(&method)));
            if first == name {
                let set = set.expect("CSS descriptors have setters");
                let get = attribute_getter(target, Accessor::Shared(&shared_getter), get);
                let set = attribute_setter(target, Accessor::Shared(&shared_setter), set);
                output.add_native(&shared_getter, get)?;
                output.add_native(&shared_setter, set)?;
            }
            let id = Literal(name);
            let setter = Ident::new(format!("{callback}_setter"));
            let get = rust! {r#"
                pub(super) fn $getter(vm: &Vm) -> ThrowCompletionOr<Value> {
                    $shared_getter(vm, $id)
                }
            "#};
            let set = rust! {r#"
                fn $setter(vm: &Vm) -> ThrowCompletionOr<Value> {
                    $shared_setter(vm, $id)
                }
            "#};
            output.add_native(&getter, get)?;
            output.add_native(&setter, set)?;
            Some(setter)
        } else {
            output.add_native(&getter, attribute_getter(target, Accessor::Named(&getter), get))?;
            if let Some(set) = set {
                let setter = Ident::new(format!("{callback}_setter"));
                output.add_native(&setter, attribute_setter(target, Accessor::Named(&setter), set))?;
                Some(setter)
            } else {
                None
            }
        };
        output.properties.push(Property::Attribute {
            is_static: *is_static,
            observable_array,
            layout: layout::property_layout(self.model, receiver, usage)?,
            name,
            getter,
            setter,
        });
        Ok(())
    }

    fn observable_array(&self, array: &Ident, name: &str, element: &Type) -> Result<Source, String> {
        let ty = self.model.resolve_type(element);
        let id = Literal(name);
        let native = crate::emit::Type::new(self.mapper.rust_type(&ty, UseSite::Conversion)?.declaration_type());
        let from_js = argument::converted_value(&self.mapper, &ty, &ty.extended_attributes, name, "value", false)?;
        let to_js = crate::emit::declarations::to_js(&self.mapper, &ty, &Expr::new("idl_value"))?;
        Ok(rust! {r#"
            struct $array;

            impl ObservableArrayAttribute for $array {
                type Owner = Implementation;
                const NAME: &'static str = $id;

                fn convert<'vm>(vm: &'vm Vm, realm: Gc<Realm>, value: Value) -> ThrowCompletionOr<Value> {
                    let idl_value: $native = $from_js?;
                    crate::bindings::world::with_call_context(vm, realm, |cx| {
                        $to_js
                    })
                }
            }
        "#})
    }

    fn setter(&self, usage: &MemberUse<'_>, target: Target<'_>, method: &str) -> Result<Option<Setter>, String> {
        let MemberKind::Attribute { name, ty, readonly, .. } = &usage.member.kind else {
            unreachable!()
        };
        let attributes = &usage.extended_attributes;
        let setter = if attributes.contains("Replaceable") || attributes.contains("LegacyLenientSetter") {
            if !*readonly || !target.is_instance() {
                return Err("[Replaceable] and [LegacyLenientSetter] require a read only regular attribute".into());
            }
            if attributes.contains("PutForwards")
                || (attributes.contains("Replaceable") && attributes.contains("LegacyLenientSetter"))
            {
                return Err("conflicting read only attribute setters".into());
            }
            let (attribute, implementation) = if attributes.contains("Replaceable") {
                ("Replaceable", Setter::Replaceable)
            } else {
                ("LegacyLenientSetter", Setter::LegacyLenientSetter)
            };
            if attributes.get(attribute) != Some("") {
                return Err(format!("[{attribute}] takes no arguments"));
            }
            Some(implementation)
        } else if let Some(forward_id) = attributes.get("PutForwards") {
            let ty = self.model.resolve_type(ty);
            let TypeKind::Named(target_name) = &ty.kind else {
                return Err("expected interface type for [PutForwards]".into());
            };
            let Some(forward) = self.model.interfaces.get(target_name.as_str()) else {
                return Err(format!("unknown [PutForwards] interface {target_name}"));
            };
            if !*readonly
                || !target.is_instance()
                || !self.model.inheritance_stack(forward).iter().any(|base| {
                    base.members.iter().any(|usage| {
                        matches!(
                            &usage.member.kind,
                            MemberKind::Attribute { name, is_static: false, .. } if name == forward_id
                        )
                    })
                })
            {
                return Err(format!("invalid [PutForwards] target {target_name}.{forward_id}"));
            }
            Some(Setter::PutForwards(forward_id.to_owned()))
        } else if *readonly {
            None
        } else {
            let value = self.model.resolve_type(ty);
            let brand = if value.is_named("any") {
                rust! {r#"
                    // SAFETY: The first argument belongs to the world of the current native call.
                    let idl_value = unsafe { cx.argument_unchecked(idl_value) };
                "#}
            } else {
                Source::default()
            };
            let conversion = setter_value(self.model, &self.mapper, ty, attributes, name)?;
            let path = Path::new(format!("Implementation::set_{}", stem(method)));
            Some(Setter::Method {
                method: path,
                conversion,
                brand,
                ce_reactions: attributes.contains("CEReactions"),
            })
        };
        Ok(setter)
    }

    // https://webidl.spec.whatwg.org/#dfn-inherit-getter
    pub(super) fn inherited_getter(
        &self,
        receiver: &resolve::Interface<'a>,
        name: &str,
    ) -> Result<(Expr, Path), String> {
        let mut path = "Implementation".to_owned();
        let mut object = "&*implementation".to_owned();
        for base in self.model.inheritance_stack(receiver).into_iter().skip(1) {
            let parent = implementation_path(base.name, &base.definition.source.path);
            object = format!("<{path} as interface::Inherits<{parent}>>::parent({object})");
            if let Some(usage) = base.members.iter().find(|usage| {
                matches!(&usage.member.kind, MemberKind::Attribute {name: id, inherit: false, is_static: false, ..} if id == name)
            }) {
                let method = method_name(&usage.extended_attributes, name)?;
                return Ok((Expr::new(object), Path::new(format!("{parent}::{method}"))));
            }
            path = parent;
        }
        Err(format!("no inherited getter for {name}"))
    }
}
