/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::emit::collections;
use crate::emit::collections::iterable::{IteratorKind, define_the_iteration_methods, iterator_prototype};
use crate::syntax::SpecialOperation;

impl<'a> Bindings<'_, 'a> {
    pub(super) fn collections(
        &self,
        receiver: &resolve::Interface<'a>,
        output: &mut Interface<'a>,
        imports: &mut Imports,
        functions: &mut IndexSet<String>,
    ) -> Result<(), String> {
        for usage in &receiver.members {
            self.collection_member(receiver, usage, output, imports, functions)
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
        let indexed_property_getter = receiver.members.iter().any(|usage| {
            matches!(&usage.member.kind,
                MemberKind::Operation { special: Some(SpecialOperation::Getter), arguments, .. }
                if arguments.first().is_some_and(|argument| self.model.resolve_type(&argument.ty).is_named("unsigned long")))
        });
        let iterator = receiver.members.iter().find_map(|usage| match &usage.member.kind {
            MemberKind::Iterable { key_type: Some(_), .. } => Some(IteratorKind::Pair),
            MemberKind::Iterable { key_type: None, .. } => Some(IteratorKind::Value),
            _ => None,
        });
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
            append_native(output, &iterator_prototype(receiver.name));
        }
        let methods = define_the_iteration_methods(indexed_property_getter, iterator);
        output.collections.iterable.append(&methods);
        Ok(())
    }

    fn collection_member(
        &self,
        receiver: &resolve::Interface<'a>,
        usage: &MemberUse<'a>,
        output: &mut Interface<'a>,
        imports: &mut Imports,
        functions: &mut IndexSet<String>,
    ) -> Result<(), String> {
        let attributes = &usage.extended_attributes;
        match &usage.member.kind {
            MemberKind::Stringifier | MemberKind::Attribute { stringifier: true, .. } => {
                let method = if let MemberKind::Attribute { name, .. } = &usage.member.kind {
                    method_name(attributes, name)?
                } else {
                    check_attributes(attributes, &["Exposed", "LegacyUnforgeable"])?;
                    "to_string".to_owned()
                };
                imports.to_js = true;
                output.collections.has_receiver = true;
                let unforgeable = attributes.contains("LegacyUnforgeable");
                let (native, registration) = collections::stringifier(&Ident::new(method), unforgeable);
                output.add_native(functions, &Ident::new("to_string_function"), native)?;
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
                    if key.nullable || !(key.is_named("DOMString") || key.is_named("CSSOMString")) {
                        return Err("maplike keys must be DOMString".into());
                    }
                    let set = writable("set");
                    if set {
                        imports.argument(&self.mapper, &value)?;
                    }
                    collections::maplike(&self.mapper, &value, set, writable("delete"), writable("clear"))?
                } else {
                    imports.argument(&self.mapper, &value)?;
                    collections::setlike(
                        &self.mapper,
                        &value,
                        writable("add"),
                        writable("delete"),
                        writable("clear"),
                    )?
                };
                if !native.is_empty() {
                    output.collections.converts_value = true;
                    append_native(output, &native);
                }
                output.collections.iterable = registration;
            }
            MemberKind::Iterable { .. } => check_attributes(attributes, &[])?,
            MemberKind::AsyncIterable { .. } | MemberKind::Operation { special: Some(_), .. } => {
                return Err("unsupported collection member".into());
            }
            _ => {}
        }
        Ok(())
    }
}

fn append_native(output: &mut Interface<'_>, source: &Source) {
    if !output.natives.is_empty() {
        output.natives.line(0);
    }
    output.natives.append(source);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::interface::interface;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(members: &str) -> Result<String, String> {
        let modules = [Module::parse(SourceFile {
            path: "DOM/A.idl".to_owned(),
            text: format!("[Exposed=*, ImplementedIn=Rust] interface A {{ {members} }};"),
        })?];
        let model = Model::resolve(&modules)?;
        Ok(interface(&Bindings::new(&model).interface("A")?).into_string())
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
    fn writable_maplike_methods_respect_explicit_operations() {
        let module = emit("maplike<DOMString, DOMString>; undefined set(DOMString key, DOMString value);").unwrap();
        assert!(module.contains("maplike::define_maplike_properties("));
        assert!(module.contains("map_delete::<Implementation>"));
        assert!(!module.contains("map_set::<Implementation>"));
        assert!(!module.contains("MaplikeDeclaration"));
        let module = emit("readonly maplike<DOMString, unsigned long>;").unwrap();
        assert!(!module.contains("map_delete::<Implementation>"));
        assert!(!module.contains("ThrowCompletionOr"));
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
}
