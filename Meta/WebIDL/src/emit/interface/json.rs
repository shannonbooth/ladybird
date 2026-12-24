/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use indexmap::IndexMap;

use super::properties::Exposure;
use super::{Bindings, method_name};
use crate::emit::{Expr, Ident, Literal, Path, Source, native_call, rust};
use crate::names::{implementation_path, module_name};
use crate::overloads::{Category, category};
use crate::resolve::{self, Model};
use crate::syntax::{AttributeModifier, MemberKind, Type, TypeKind};

struct Attribute {
    getter: Source,
    exposure: Exposure,
}

// https://webidl.spec.whatwg.org/#dfn-json-types
fn json_type(model: &Model<'_>, ty: &Type, visiting: &mut Vec<String>) -> bool {
    let ty = model.resolve_type(ty);
    match &ty.kind {
        TypeKind::Sequence(element) | TypeKind::FrozenArray(element) => json_type(model, element, visiting),
        TypeKind::Record(pair) => json_type(model, &pair[1], visiting),
        TypeKind::Promise(_) | TypeKind::AsyncSequence(_) | TypeKind::ObservableArray(_) => false,
        TypeKind::Union(members) => members.iter().all(|member| json_type(model, member, visiting)),
        TypeKind::Named(name) => {
            if let Some(interface) = model.interfaces.get(name.as_str()) {
                return model.inheritance_stack(interface).iter().any(|base| {
                    base.members.iter().any(|usage| {
                        matches!(&usage.member.kind, MemberKind::Operation {name: Some(name), is_static: false, ..} if name == "toJSON")
                    })
                });
            }
            if let crate::syntax::TypeName::Identifier(name) = name
                && let Some(dictionary) = model.dictionaries.get(name.as_str())
            {
                if visiting.contains(name) {
                    return true;
                }
                visiting.push(name.clone());
                let mut current = Some(dictionary);
                while let Some(d) = current {
                    if !d
                        .members
                        .iter()
                        .all(|(_, member)| json_type(model, &member.ty, visiting))
                    {
                        visiting.pop();
                        return false;
                    }
                    current = d.parent.map(|parent| &model.dictionaries[parent]);
                }
                visiting.pop();
                return true;
            }
            matches!(
                category(model, &ty),
                Some(Category::Numeric | Category::Boolean | Category::String | Category::Object)
            )
        }
    }
}

impl<'a> Bindings<'a> {
    // https://webidl.spec.whatwg.org/#default-tojson-steps
    pub(super) fn default_to_json(&self, receiver: &resolve::Interface<'a>) -> Result<Source, String> {
        // 1. Let map be a new ordered map.
        let mut map = IndexMap::new();

        // 2. Let stack be the result of creating an inheritance stack for interface I.
        let mut stack = self.model.inheritance_stack(receiver);
        let mut bases = Source::default();
        let mut derived = Ident::new("implementation");
        for base in stack.iter().skip(1) {
            let parent = Ident::new(module_name(base.name));
            let path = Path::new(implementation_path(base.name, &base.definition.source.path));
            rust!(bases, "let $parent: &$path = interface::Inherits::parent($derived);");
            derived = parent;
        }

        // 3. Invoke collect attribute values of an inheritance stack given this, stack, and map.
        self.collect_attribute_values_of_an_inheritance_stack(receiver, &mut stack, &mut map)?;

        let create = rust! {r#"
            // 4. Let result be OrdinaryObjectCreate(%Object.prototype%).
            let result = interface::create_dictionary_object(caller);
        "#};

        // 5. For each key → value of map,
        let mut entries = Source::default();
        for (key, value) in map {
            let id = Literal(key);
            let getter = value.getter;
            let entry = rust! {r#"
                //     1. Let k be key converted to a JavaScript value.
                let k = const { &libjs_rust::api::PropertyKey::from_constant_string($id) };
                //     2. Let v be value converted to a JavaScript value.
                let v: ThrowCompletionOr<Value> = {
                    $getter
                };
                //     3. Perform ! CreateDataPropertyOrThrow(result, k, v).
                interface::set_dictionary_member(caller, result, k, v?)?;
            "#};
            entries.append(&value.exposure.guard(entry));
        }

        Ok(rust! {r#"
            // https://webidl.spec.whatwg.org/#default-tojson-steps
            fn default_to_json(implementation: &Implementation, cx: CallContext<'_>) -> ThrowCompletionOr<Gc<Object>> {
                let vm = cx.vm();
                let realm = vm.current_realm().expect("a native function runs in a realm");
                $bases
                cx.with_brand(|cx| {
                    CallContext::new(vm, realm).with_brand(|caller| {
                        $create
                        $entries
                        // 6. Return result.
                        Ok(result)
                    })
                })
            }
        "#})
    }

    // https://webidl.spec.whatwg.org/#collect-attribute-values-of-an-inheritance-stack
    fn collect_attribute_values_of_an_inheritance_stack(
        &self,
        object: &resolve::Interface<'a>,
        stack: &mut Vec<&resolve::Interface<'a>>,
        map: &mut IndexMap<&'a str, Attribute>,
    ) -> Result<(), String> {
        // 1. Let I be the result of popping from stack.
        let i = stack.pop().unwrap();

        // 2. Invoke collect attribute values given object, I, and map.
        self.collect_attribute_values(object, i, map)?;

        // 3. If stack is not empty, then invoke collect attribute values of an inheritance stack given object, stack, and map.
        if !stack.is_empty() {
            self.collect_attribute_values_of_an_inheritance_stack(object, stack, map)?;
        }
        Ok(())
    }

    // https://webidl.spec.whatwg.org/#collect-attribute-values
    fn collect_attribute_values(
        &self,
        object: &resolve::Interface<'a>,
        i: &resolve::Interface<'a>,
        map: &mut IndexMap<&'a str, Attribute>,
    ) -> Result<(), String> {
        // 1. If a toJSON operation with a [Default] extended attribute is declared on I, then for each exposed regular attribute attr that is an interface member of I, in order:
        if i.members.iter().any(|usage| {
            usage.extended_attributes.contains("Default")
                && matches!(&usage.member.kind, MemberKind::Operation {name: Some(name), ..} if name == "toJSON")
        }) {
            for attr in &i.members {
                if attr.extended_attributes.contains("FIXME") {
                    continue;
                }
                let MemberKind::Attribute { name, ty, modifier, .. } = &attr.member.kind else {
                    continue;
                };
                if *modifier == AttributeModifier::Static {
                    continue;
                }
                let exposure = Exposure::new(i.name, name, attr)?;

                //     1. If attr’s type is not a JSON type, then continue.
                if !json_type(self.model, ty, &mut Vec::new()) {
                    continue;
                }

                //     2. Let id be the identifier of attr.
                let id = name.as_str();

                //     3. Let value be the result of running the getter steps of attr with object as this.
                let result = self.mapper.result(i, attr)?;
                let (receiver, method) = if *modifier == AttributeModifier::Inherit {
                    self.inherited_getter(object, id)?
                } else {
                    let method = method_name(&attr.extended_attributes, id)?;
                    let (receiver, path) = if i.name == object.name {
                        ("implementation".to_owned(), "Implementation".to_owned())
                    } else {
                        (
                            module_name(i.name),
                            implementation_path(i.name, &i.definition.source.path),
                        )
                    };
                    (Expr::new(receiver), Path::new(format!("{path}::{method}")))
                };
                let (call, conversion) = native_call(&self.mapper, Some(receiver), &method, &[], result, false)?;
                let mut getter = Source::default();
                if attr.extended_attributes.contains("NeedsCallerRealm") {
                    rust!(getter, "let cx = caller;");
                }
                getter.append(&call);
                getter.append(&conversion);
                let value = Attribute { getter, exposure };

                //     4. Set map[id] to value.
                map.insert(id, value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::Module;

    #[test]
    fn default_to_json_uses_exposed_json_attributes_in_inheritance_order() {
        let modules = [Module::fixture(
            "Example/Point.idl",
            "
                [ImplementedIn=Rust] interface Base {
                    readonly attribute long x;
                    readonly attribute any ignored;
                    [FIXME] readonly attribute long unavailable;
                    [Default] object toJSON();
                };
                [ImplementedIn=Rust] interface Point : Base {
                    [SecureContext, ImplementedAs=pointLabel, NeedsCallerRealm] readonly attribute DOMString? label;
                    [Default] object toJSON();
                };
            ",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let source = Bindings::new(&model).interface("Point").unwrap().into_string();
        let body = source.split_once("fn to_json_function(").unwrap().1;
        let (operation, body) = body.split_once("fn default_to_json(").unwrap();
        assert_eq!(operation.matches("this_implementation(").count(), 1);
        assert!(operation.contains("7. If operation is declared with a [Default]"));
        assert!(!operation.contains("FIXME: 7."));
        assert!(operation.contains("let result = default_to_json(&implementation, cx)?;"));
        assert!(operation.contains("8. Otherwise, set R"));
        assert!(body.contains("interface::Inherits::parent(implementation)"));
        assert!(!body.contains("this_implementation("));
        assert!(!body.contains("_getter(vm)"));
        let x = body.find("::Base::x(base, cx)").unwrap();
        let guard = body.find("if Condition::SecureContext.is_satisfied(realm)").unwrap();
        let label = body.find("Implementation::point_label(implementation, cx)").unwrap();
        assert!(body[guard..label].contains("let cx = caller;"));
        assert!(x < guard && guard < label);
        assert!(!body.contains("ignored_getter"));
        assert!(!body.contains("unavailable_getter"));
        assert!(!body.contains("\"unavailable\""));
    }
}
