/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::emit::argument::property_setter_value;
use crate::emit::collections;
use crate::emit::collections::async_iterable::{
    AsyncIterator, convert_arguments_for_an_asynchronous_iterator_method, define_the_asynchronous_iteration_methods,
};
use crate::emit::collections::iterable::{IteratorKind, define_the_iteration_methods, iterator_prototype};
use crate::emit::collections::legacy::{self, IndexedGetter, LegacyProperties, NamedGetter};
use crate::syntax::SpecialOperation;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PropertyKey {
    Named,
    Indexed,
}

pub(crate) fn property_key(model: &Model<'_>, usage: &MemberUse<'_>) -> Option<PropertyKey> {
    let MemberKind::Operation {
        special: Some(_),
        arguments,
        ..
    } = &usage.member.kind
    else {
        return None;
    };
    let argument = arguments.first()?;
    let key = model.resolve_type(&argument.ty);
    if key.nullable || argument.optional || argument.variadic {
        return None;
    }
    if key.is_named("unsigned long") {
        Some(PropertyKey::Indexed)
    } else if key.is_named("DOMString") {
        Some(PropertyKey::Named)
    } else {
        None
    }
}

pub(crate) fn has_property_getter(model: &Model<'_>, interface: &resolve::Interface<'_>, key: PropertyKey) -> bool {
    interface.members.iter().any(|usage| {
        matches!(
            usage.member.kind,
            MemberKind::Operation {
                special: Some(SpecialOperation::Getter),
                ..
            }
        ) && property_key(model, usage) == Some(key)
    })
}

#[derive(Default)]
struct Declarations {
    properties: LegacyProperties,
    iterator: Option<IteratorKind>,
    async_iterator: Option<AsyncIterator>,
}

impl<'a> Bindings<'a> {
    pub(super) fn collections(&self, output: &mut Interface<'a>) -> Result<(), String> {
        let receiver = output.idl;
        let target = if receiver.extended_attributes.contains("Global") {
            Expr::new("instance")
        } else {
            Expr::new("prototype")
        };
        let mut declarations = Declarations::default();
        for usage in &receiver.members {
            self.collection_member(usage, output, &mut declarations, &target)
                .map_err(|error| {
                    let source = usage.origin.source;
                    let span = usage.member.span;
                    let location = source.location(span.start);
                    format!(
                        "{location}: {}: {error} in {}",
                        receiver.name,
                        &source.text[span.start..span.end]
                    )
                })?;
        }
        let Declarations {
            properties,
            iterator,
            async_iterator,
        } = declarations;
        let indexed_property_getter = properties.indexed.is_some();
        let implementation = if output.inheritance.descendants.is_empty() {
            Expr::new("interface::implementation_of::<Implementation>(wrapper)")
        } else {
            output.collections.has_receiver |= indexed_property_getter || properties.named.is_some();
            Expr::new(r#"Receiver::from_wrapper(wrapper).expect("a wrapper of the declaring interface")"#)
        };
        if indexed_property_getter || properties.named.is_some() {
            let getter = legacy::legacy_platform_object_get_own_property(&output.module, &properties, &implementation);
            output.append_native(&getter);
        }
        if properties.named.is_some() {
            output.append_native(&legacy::supported_property_names(&output.module, &implementation));
        }
        if let Some(setter) = &properties.indexed_setter {
            output.append_native(&legacy::invoke_indexed_setter(&output.module, setter, &implementation));
        }
        if let Some(setter) = &properties.named_setter {
            output.append_native(&legacy::invoke_named_setter(&output.module, setter, &implementation));
        }
        if let Some(deleter) = &properties.deleter {
            output.append_native(&legacy::legacy_platform_object_delete(
                &output.module,
                deleter,
                &implementation,
            ));
        }
        if iterator == Some(IteratorKind::Value) && !indexed_property_getter {
            return Err(format!(
                "{} has a value iterator but no indexed property getter",
                receiver.name
            ));
        }
        if iterator == Some(IteratorKind::Pair) {
            if indexed_property_getter || !output.collections.iterable.is_empty() {
                return Err(format!("{} has incompatible iteration methods", receiver.name));
            }
            output.append_native(&iterator_prototype(receiver.name));
        }
        let methods = define_the_iteration_methods(indexed_property_getter, iterator, &target);
        output.collections.iterable.append(&methods);
        let (natives, methods) = define_the_asynchronous_iteration_methods(
            receiver.name,
            async_iterator.as_ref(),
            !output.collections.iterable.is_empty(),
            receiver.extended_attributes.contains("DefinesAsyncIteratorReturn"),
            &target,
        )?;
        if !natives.is_empty() {
            output.append_native(&natives);
            output.collections.has_receiver = true;
            output.collections.async_iterable = methods;
        }
        Ok(())
    }

    fn collection_member(
        &self,
        usage: &MemberUse<'a>,
        output: &mut Interface<'a>,
        declarations: &mut Declarations,
        target: &Expr,
    ) -> Result<(), String> {
        let receiver = output.idl;
        let properties = &mut declarations.properties;
        let attributes = &usage.extended_attributes;
        match &usage.member.kind {
            MemberKind::Stringifier | MemberKind::Attribute { stringifier: true, .. } => {
                let method = if let MemberKind::Attribute { name, .. } = &usage.member.kind {
                    method_name(attributes, name)?
                } else {
                    check_attributes(attributes, &["Exposed", "LegacyUnforgeable", "SecureContext"])?;
                    "to_string".to_owned()
                };
                output.collections.has_receiver = true;
                let unforgeable = attributes.contains("LegacyUnforgeable");
                let (native, registration) = collections::stringifier(&Ident::new(method), unforgeable, target);
                output.add_native(&Ident::new("to_string_function"), native)?;
                let exposure = Exposure::new(&receiver.extended_attributes, attributes)?;
                let registration = exposure.guard(receiver.name, "toString", registration);
                if unforgeable {
                    output.collections.unforgeable.append(&registration);
                } else {
                    output.collections.stringifier = registration;
                }
            }
            MemberKind::Maplike {
                value_type, readonly, ..
            }
            | MemberKind::Setlike { value_type, readonly } => {
                check_attributes(attributes, &[])?;
                if !output.collections.iterable.is_empty() {
                    return Err("multiple collection declarations".into());
                }
                let writable = |name| {
                    !readonly
                        && !receiver.members.iter().any(|other| {
                            matches!(&other.member.kind,
                                MemberKind::Operation { name: Some(operation), is_static: false, .. }
                                if operation == name)
                        })
                };
                let value = self.model.resolve_type(value_type);
                let (native, registration) = if let MemberKind::Maplike { key_type, .. } = &usage.member.kind {
                    let key = self.model.resolve_type(key_type);
                    if key.nullable || !key.is_named("DOMString") {
                        return Err("maplike keys must be DOMString".into());
                    }
                    collections::maplike(
                        &self.mapper,
                        &value,
                        writable("set"),
                        writable("delete"),
                        writable("clear"),
                        target,
                    )?
                } else {
                    collections::setlike(
                        &self.mapper,
                        &value,
                        writable("add"),
                        writable("delete"),
                        writable("clear"),
                        target,
                    )?
                };
                if !native.is_empty() {
                    output.append_native(&native);
                }
                output.collections.iterable = registration;
            }
            MemberKind::Iterable { key_type, .. } => {
                check_attributes(attributes, &[])?;
                let iterator = if key_type.is_some() {
                    IteratorKind::Pair
                } else {
                    IteratorKind::Value
                };
                if declarations.iterator.replace(iterator).is_some() {
                    return Err("duplicate iterable declaration".into());
                }
            }
            MemberKind::Operation {
                special: Some(SpecialOperation::Getter),
                name,
                arguments,
                return_type,
                ..
            } => {
                if arguments.len() != 1 {
                    return Err("a property getter must take one argument".into());
                }
                let nullable = self.model.resolve_type(return_type).nullable;
                match property_key(self.model, usage) {
                    Some(PropertyKey::Indexed) => {
                        check_attributes(attributes, &["ImplementedAs"])?;
                        if properties.indexed.is_some() {
                            return Err("duplicate indexed property getter".into());
                        }
                        let length = receiver
                            .members
                            .iter()
                            .find(|other| {
                                matches!(
                                    &other.member.kind,
                                    MemberKind::Attribute { name, is_static: false, .. } if name == "length"
                                )
                            })
                            .ok_or("indexed properties require a length attribute")?;
                        let method = method_name(attributes, name.as_deref().unwrap_or("item"))?;
                        properties.indexed = Some(IndexedGetter {
                            method: Ident::new(method),
                            length: Ident::new(method_name(&length.extended_attributes, "length")?),
                            nullable,
                        });
                    }
                    Some(PropertyKey::Named) => {
                        if properties.named.is_some() {
                            return Err("duplicate named property getter".into());
                        }
                        let method = if let Some(name) = name {
                            check_attributes(attributes, &["ImplementedAs"])?;
                            if !nullable {
                                return Err(
                                    "a named property getter with an identifier must return a nullable type".into()
                                );
                            }
                            method_name(attributes, name)?
                        } else {
                            check_attributes(attributes, &[])?;
                            "determine_value_of_named_property".to_owned()
                        };
                        properties.named = Some(NamedGetter {
                            method: Ident::new(method),
                            anonymous: name.is_none(),
                        });
                    }
                    None => return Err("unsupported property getter key".into()),
                }
            }
            MemberKind::Operation {
                special: Some(special @ (SpecialOperation::Setter | SpecialOperation::Deleter)),
                name,
                arguments,
                return_type,
                ..
            } => {
                let key = property_key(self.model, usage).ok_or("unsupported property key")?;
                if !receiver.members.iter().any(|other| {
                    matches!(
                        &other.member.kind,
                        MemberKind::Operation {
                            special: Some(SpecialOperation::Getter),
                            ..
                        }
                    ) && property_key(self.model, other) == Some(key)
                }) {
                    return Err("a setter or deleter requires a matching property getter".into());
                }
                let result = self.model.resolve_type(return_type);
                let returns_boolean = *special == SpecialOperation::Deleter && result.is_named("boolean");
                if result.nullable || !(result.is_named("undefined") || returns_boolean) {
                    return Err("expected an undefined property setter or an undefined or boolean deleter".into());
                }
                let method = if let Some(name) = name {
                    check_attributes(attributes, &["ImplementedAs", "CEReactions"])?;
                    Some(Ident::new(method_name(attributes, name)?))
                } else {
                    check_attributes(attributes, &["CEReactions"])?;
                    None
                };
                let ce_reactions = attributes.contains("CEReactions");
                if *special == SpecialOperation::Setter {
                    let [_, value] = arguments.as_slice() else {
                        return Err("a setter takes two arguments".into());
                    };
                    if value.optional || value.variadic {
                        return Err("a setter requires a single non-optional value".into());
                    }
                    let conversion = property_setter_value(
                        &self.mapper,
                        &self.model.resolve_type(&value.ty),
                        &value.extended_attributes,
                        &value.name,
                    )?;
                    let setter = match key {
                        PropertyKey::Indexed => &mut properties.indexed_setter,
                        PropertyKey::Named => &mut properties.named_setter,
                    };
                    if setter
                        .replace(legacy::Setter {
                            method,
                            conversion,
                            ce_reactions,
                        })
                        .is_some()
                    {
                        return Err("duplicate property setter".into());
                    }
                } else {
                    if key != PropertyKey::Named || arguments.len() != 1 {
                        return Err("a deleter takes one property name".into());
                    }
                    if properties
                        .deleter
                        .replace(legacy::Deleter {
                            method,
                            ce_reactions,
                            returns_boolean,
                        })
                        .is_some()
                    {
                        return Err("duplicate property deleter".into());
                    }
                }
            }
            MemberKind::AsyncIterable {
                key_type, arguments, ..
            } => {
                check_attributes(attributes, &[])?;
                if declarations.async_iterator.is_some() {
                    return Err("duplicate asynchronous iterable declaration".into());
                }
                let mut locals = IndexSet::new();
                for parameter in arguments {
                    check_attributes(
                        &parameter.extended_attributes,
                        &[
                            "Clamp",
                            "EnforceRange",
                            "LegacyNullToEmptyString",
                            "AllowShared",
                            "AllowResizable",
                        ],
                    )?;
                    if !parameter.optional || parameter.variadic {
                        return Err("an asynchronous iterator takes only optional arguments".into());
                    }
                    if !locals.insert(local_name(&parameter.name)) {
                        return Err(format!("duplicate argument local {}", parameter.name));
                    }
                }
                let (conversions, idl_args) =
                    convert_arguments_for_an_asynchronous_iterator_method(&self.mapper, arguments)?;
                declarations.async_iterator = Some(AsyncIterator {
                    pair: key_type.is_some(),
                    conversions,
                    idl_args,
                });
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(members: &str) -> Result<String, String> {
        emit_with_attributes("", members)
    }

    fn emit_with_attributes(attributes: &str, members: &str) -> Result<String, String> {
        let modules = [Module::parse(SourceFile {
            path: "DOM/A.idl".to_owned(),
            text: format!("[Exposed=*, ImplementedIn=Rust{attributes}] interface A {{ {members} }};"),
        })?];
        let model = Model::resolve(&modules)?;
        Ok(Bindings::new(&model).interface("A")?.into_string())
    }

    #[test]
    fn stringifiers_use_the_getter_or_stringification_behavior() {
        let module = emit("stringifier readonly attribute USVString href;").unwrap();
        assert_eq!(module.matches("Implementation::href(&implementation, cx)").count(), 2);
        assert!(module.contains(r#""toString", web_native!(to_string_function), 0"#));

        let module = emit("[Exposed=Window] stringifier;").unwrap();
        assert!(module.contains("Implementation::to_string(&implementation, cx)"));
        assert!(module.contains("interface::realm_is_window(realm)"));
        assert!(emit("stringifier; stringifier;").unwrap_err().contains("duplicate"));
    }

    #[test]
    fn collection_methods_store_converted_values() {
        let module = emit("maplike<DOMString, DOMString>;").unwrap();
        assert!(module.contains("fn convert_value("));
        assert!(module.contains("PrimitiveString::create(vm, converted)"));
        for member in ["setlike<long>;", "maplike<DOMString, long>;", "setlike<DOMString?>;"] {
            let error = emit(member).unwrap_err();
            assert!(error.contains("collection values must be"), "{error}");
        }
    }

    #[test]
    fn writable_maplike_methods_respect_explicit_operations() {
        let module = emit("maplike<DOMString, DOMString>; undefined set(DOMString key, DOMString value);").unwrap();
        assert!(module.contains("maplike::define_maplike_properties("));
        assert!(module.contains("map_delete::<Implementation>"));
        assert!(!module.contains("map_set::<Implementation>"));
        assert!(!module.contains("MaplikeDeclaration"));
        let module = emit("readonly maplike<DOMString, unsigned long>;").unwrap();
        assert!(!module.contains("map_delete::<Implementation>"));
        assert!(!module.contains("-> ThrowCompletionOr"));
        assert!(!module.contains("MaplikeDeclaration"));
        let error = emit("maplike<long, long>;").unwrap_err();
        assert!(error.contains("DOM/A.idl:1:"));
        assert!(error.contains("maplike keys must be DOMString in maplike<long, long>;"));
    }

    #[test]
    fn setlike_checks_the_converted_value() {
        let module = emit("setlike<DOMString>;").unwrap();
        assert!(module.contains("SetlikeDeclaration for Implementation"));
        assert!(module.contains("conversions::to_dom_string(vm, value)?"));
        assert!(module.contains("PrimitiveString::create(vm, converted)"));
        assert!(module.contains("set_add::<Implementation>"));
        assert!(module.contains("set_delete::<Implementation>"));
        assert!(module.contains("set_clear::<Implementation>"));
    }

    #[test]
    fn pair_iterators_install_the_runtime_methods_and_prototype() {
        let module = emit("iterable<DOMString, DOMString>;").unwrap();
        assert!(module.contains("impl DefaultIteratorClasses for Implementation"));
        assert!(module.contains("super::wrapper_classes::A_ITERATOR_HOST_CLASS"));
        assert!(module.contains("iterable::define_pair_iterator_properties("));
        assert!(module.contains("web_native!(iterable::for_each::<Implementation>)"));
        assert!(!module.contains("define_indexed_properties_iterator"));
        assert!(
            emit("iterable<DOMString>;")
                .unwrap_err()
                .contains("no indexed property")
        );
    }

    #[test]
    fn indexed_getters_install_with_regular_operations_before_iteration() {
        let module = emit("readonly attribute unsigned long length; getter DOMString? item(unsigned long index); stringifier; iterable<DOMString>;").unwrap();
        assert!(module.contains("web_rust_a_item_value"));
        assert!(module.contains("let Ok(Some(value))"));
        let stringifier = module.find(r#""toString", web_native!"#).unwrap();
        let item = module.find(r#""item", web_native!"#).unwrap();
        let indexed = module.find("define_indexed_properties_iterator").unwrap();
        let iterator = module.find("define_value_iterator_properties").unwrap();
        assert!(item < stringifier && stringifier < indexed && indexed < iterator);
    }

    #[test]
    fn anonymous_indexed_getters_check_the_implemented_length() {
        let module = emit("[ImplementedAs=len] readonly attribute unsigned long length; [ImplementedAs=at] getter DOMString (unsigned long index);").unwrap();
        assert!(module.contains("let length = cx.with_brand(|cx| Implementation::len"));
        assert!(module.contains("if index >= length"));
        assert!(module.contains("Implementation::at(&implementation, cx, index)"));
        assert!(!module.contains("define_value_iterator_properties"));
    }

    #[test]
    fn named_getters_define_hooks_and_optional_methods() {
        let module = emit("getter DOMString? namedItem(DOMString name);").unwrap();
        for hook in [
            "named_item_value",
            "supported_property_names",
            "is_supported_property_name",
        ] {
            assert!(module.contains(&format!("fn web_rust_a_{hook}(")));
        }
        assert!(module.contains("Implementation::is_supported_property_name(&implementation, cx, &name)"));
        assert!(!module.contains("supported_property_names(&implementation, cx).contains"));
        assert!(module.contains("fn named_item_function("));
        assert!(module.contains("let Ok(Some(value))"));
        let module = emit("getter DOMString (DOMString name);").unwrap();
        assert!(module.contains("Implementation::determine_value_of_named_property("));
        assert!(!module.contains("named_item_function"));
    }

    #[test]
    fn indexed_setters_convert_before_reactions_and_select_both_hooks() {
        let module = emit("readonly attribute unsigned long length; getter DOMString (unsigned long index); [CEReactions] setter undefined (unsigned long index, DOMString value);").unwrap();
        for kind in ["new", "existing"] {
            let hook = format!("fn web_rust_a_set_value_of_{kind}_indexed_property");
            let body = module.split_once(&hook).unwrap().1;
            assert!(body.find("to_dom_string(vm, v)").unwrap() < body.find("with_custom_element_reactions(").unwrap());
            assert!(body.contains(&format!("Implementation::set_value_of_{kind}_indexed_property(")));
        }
        assert!(
            emit("setter undefined (unsigned long index, long value);")
                .unwrap_err()
                .contains("matching property getter")
        );
    }

    #[test]
    fn indexed_setters_with_identifiers_share_the_declared_method() {
        let module = emit(
            "readonly attribute unsigned long length;
             getter DOMString (unsigned long index);
             [CEReactions, ImplementedAs=replace] setter undefined setItem(unsigned long index, DOMString value);",
        )
        .unwrap();
        assert!(module.contains("fn set_item_function("));
        assert!(module.contains("fn web_rust_a_set_value_of_indexed_property("));
        assert!(!module.contains("set_value_of_new_indexed_property"));
        assert!(!module.contains("set_value_of_existing_indexed_property"));
        assert_eq!(module.matches("Implementation::replace(").count(), 2);
        assert_eq!(module.matches("with_custom_element_reactions(||").count(), 2);
    }

    #[test]
    fn property_setters_throw_for_unknown_enumeration_values() {
        let modules = [Module::parse(SourceFile {
            path: "DOM/A.idl".to_owned(),
            text: r#"enum Mode { "idle", "active" };
                [ImplementedIn=Rust] interface A {
                    getter Mode (DOMString key);
                    setter undefined (DOMString key, Mode value);
                };"#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let module = Bindings::new(&model).interface("A").unwrap().into_string();
        assert_eq!(module.matches("conversions::FromJs>::from_js(vm, v)?").count(), 2);
        assert!(!module.contains("conversions::Enumeration>::from_string"));
    }

    #[test]
    fn property_setters_reject_optional_and_variadic_values() {
        for value in ["optional long value", "long... values"] {
            let members = format!("getter long (DOMString key); setter undefined (DOMString key, {value});");
            assert!(emit(&members).unwrap_err().contains("non-optional value"));
        }
    }

    #[test]
    fn boolean_deleters_relay_failure_to_the_wrapper() {
        for operation in ["removeItem", ""] {
            let module = emit(&format!(
                "getter DOMString? getItem(DOMString key); deleter boolean {operation}(DOMString key);"
            ))
            .unwrap();
            let hook = module.split_once("fn web_rust_a_delete_value(").unwrap().1;
            assert!(hook.contains(".map(libjs_rust::api::Value::from_bool)"));
            assert_eq!(module.contains("fn remove_item_function("), !operation.is_empty());
        }
        let module =
            emit("getter DOMString? getItem(DOMString key); deleter undefined removeItem(DOMString key);").unwrap();
        assert!(module.contains(".map(|()| libjs_rust::api::Value::UNDEFINED)"));
    }

    #[test]
    fn named_setters_and_deleters_reuse_the_declared_operations() {
        let module = emit("getter DOMString? getItem(DOMString key); setter undefined setItem(DOMString key, DOMString value); deleter undefined removeItem(DOMString key);").unwrap();
        assert!(module.contains("fn web_rust_a_set_value_of_named_property("));
        assert!(module.contains("fn web_rust_a_delete_value("));
        assert!(module.contains("Implementation::set_item(&implementation, cx, name, idl_value)"));
        assert!(module.contains("Implementation::remove_item(&implementation, cx, name)"));
        assert!(module.contains("fn set_item_function("));
        assert!(module.contains("fn remove_item_function("));
        let module = emit("getter DOMString (DOMString name); [CEReactions] setter undefined (DOMString name, DOMString value); [CEReactions] deleter undefined (DOMString name);").unwrap();
        assert!(module.contains("set_value_of_new_named_property"));
        assert!(module.contains("set_value_of_existing_named_property"));
        assert!(module.contains("delete_existing_named_property"));
        assert_eq!(module.matches("with_custom_element_reactions(").count(), 3);
    }

    #[test]
    fn async_pair_iterator_checks_the_symbol_identifier() {
        let module = emit("async iterable<DOMString, DOMString>;").unwrap();
        assert!(module.contains("impl DefaultAsyncIteratorClasses for Implementation"));
        assert!(module.contains("super::wrapper_classes::A_ASYNC_ITERATOR_HOST_CLASS"));
        assert!(module.contains(r#"this_implementation(vm, "%Symbol.asyncIterator%", SecurityCheckType::Method)"#));
        assert!(module.contains(r#"this_implementation(vm, "keys", SecurityCheckType::Method)"#));
        assert!(module.contains(r#"this_implementation(vm, "values", SecurityCheckType::Method)"#));
        assert!(module.contains("define_pair_async_iterator_properties("));
        assert!(module.contains("AsyncIterationKind::KeyValue"));
        assert!(module.contains("AsyncIterationKind::Key)"));
        assert!(module.contains("AsyncIterationKind::Value"));
        assert!(!module.contains("async_iterator_return"));
    }

    #[test]
    fn async_value_iterator_converts_its_optional_arguments() {
        let module = emit_with_attributes(
            ", DefinesAsyncIteratorReturn",
            "async iterable<any>(optional boolean reverse = false);",
        )
        .unwrap();
        assert!(module.contains("async_iterable::async_iterator_return::<Implementation>"));
        assert!(module.contains("let idl_reverse = if v.is_undefined()"));
        assert!(module.contains("define_async_iterator_properties("));
        assert!(!module.contains("async_entries_function"));
        assert!(
            emit("iterable<long, long>; async iterable<long>;")
                .unwrap_err()
                .contains("both synchronous and asynchronous")
        );
    }
}
