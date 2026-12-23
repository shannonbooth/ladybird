/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use indexmap::IndexMap;

use super::*;
use crate::emit::Literal;
use crate::overloads::{Category, category};

struct Attribute {
    getter: Path,
    exposure: Exposure,
    owner: String,
}

// https://webidl.spec.whatwg.org/#dfn-json-types
fn json_type(model: &Model<'_>, ty: &Type, visiting: &mut Vec<String>) -> bool {
    let ty = model.resolve_type(ty);
    match &ty.kind {
        TypeKind::Parameterized { name, parameters } => match name.as_str() {
            "sequence" | "FrozenArray" => json_type(model, &parameters[0], visiting),
            "record" => json_type(model, &parameters[1], visiting),
            _ => false,
        },
        TypeKind::Union(members) => members.iter().all(|member| json_type(model, member, visiting)),
        TypeKind::Named(name) => {
            if let Some(interface) = model.interfaces.get(name.as_str()) {
                return model.inheritance_stack(interface).iter().any(|base| {
                    base.members.iter().any(|usage| {
                        matches!(&usage.member.kind, MemberKind::Operation {name: Some(name), is_static: false, ..} if name == "toJSON")
                    })
                });
            }
            if let Some(dictionary) = model.dictionaries.get(name.as_str()) {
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

impl<'a> Bindings<'_, 'a> {
    // https://webidl.spec.whatwg.org/#default-tojson-steps
    pub(super) fn default_to_json(&self, receiver: &resolve::Interface<'a>) -> Result<Source, String> {
        // 1. Let map be a new ordered map.
        let mut map = IndexMap::new();

        // 2. Let stack be the result of creating an inheritance stack for interface I.
        let mut stack = self.model.inheritance_stack(receiver);

        // 3. Invoke collect attribute values of an inheritance stack given this, stack, and map.
        self.collect_attribute_values_of_an_inheritance_stack(receiver, &mut stack, &mut map)?;

        let create = rust! {r#"
            // 4. Let result be OrdinaryObjectCreate(%Object.prototype%).
            let result = interface::create_dictionary_object(cx);
        "#};

        // 5. For each key → value of map,
        let mut entries = Source::default();
        for (key, value) in map {
            let id = Literal(key);
            let getter = value.getter;
            let entry = rust! {r#"
                // 1. Let k be key converted to a JavaScript value.
                let k = const { &libjs_rust::api::PropertyKey::from_constant_string($id) };
                // 2. Let v be value converted to a JavaScript value.
                let v = $getter(vm)?;
                // 3. Perform ! CreateDataPropertyOrThrow(result, k, v).
                interface::set_dictionary_member(cx, result, k, v)?;
            "#};
            entries.append(&value.exposure.guard(&value.owner, key, entry));
        }

        Ok(rust! {r#"
            // https://webidl.spec.whatwg.org/#default-tojson-steps
            fn default_to_json(vm: &Vm) -> ThrowCompletionOr<Gc<Object>> {
                let realm = vm.current_realm().expect("a native function runs in a realm");
                CallContext::new(vm, realm).with_brand(|cx| {
                    $create
                    $entries
                    // 6. Return result.
                    Ok(result)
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
            if !i.implemented_in_rust() {
                return Err(format!("cannot invoke the default toJSON of {}", i.name));
            }
            for attr in &i.members {
                let MemberKind::Attribute {
                    name,
                    ty,
                    is_static: false,
                    ..
                } = &attr.member.kind
                else {
                    continue;
                };
                if attr.extended_attributes.contains("FIXME") {
                    continue;
                }
                let exposure = Exposure::new(&i.extended_attributes, &attr.extended_attributes)?;

                // 1. If attr’s type is not a JSON type, then continue.
                if !json_type(self.model, ty, &mut Vec::new()) {
                    continue;
                }

                // 2. Let id be the identifier of attr.
                let id = name.as_str();

                // 3. Let value be the result of running the getter steps of attr with object as this.
                // NB: The generated getter runs in the caller's realm when the property is added.
                let identifier = rust_identifier(id);
                let callback = attr
                    .extended_attributes
                    .get("AttributeCallbackName")
                    .unwrap_or_else(|| stem(&identifier));
                let getter = if i.name == object.name {
                    Path::new(format!("{callback}_getter"))
                } else {
                    Path::new(format!("super::{}::{callback}_getter", module_name(i.name)))
                };
                let value = Attribute {
                    getter,
                    exposure,
                    owner: i.name.to_owned(),
                };

                // 4. Set map[id] to value.
                map.insert(id, value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::interface::interface;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    #[test]
    fn default_to_json_uses_exposed_json_attributes_in_inheritance_order() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Point.idl".to_owned(),
            text: "
                [ImplementedIn=Rust] interface Base {
                    readonly attribute long x;
                    readonly attribute any ignored;
                    [Default] object toJSON();
                };
                [ImplementedIn=Rust] interface Point : Base {
                    [SecureContext] readonly attribute DOMString? label;
                    [Default] object toJSON();
                };
            "
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let plan = Bindings::new(&model).interface("Point").unwrap();
        let source = interface(&plan).into_string();
        let body = source.split_once("fn to_json_function(").unwrap().1;
        let (operation, body) = body.split_once("fn default_to_json(").unwrap();
        assert_eq!(operation.matches("this_implementation(").count(), 1);
        assert!(operation.contains("7. If operation is declared with a [Default]"));
        assert!(!operation.contains("FIXME: 7."));
        assert!(operation.contains("let result = default_to_json(vm)?;"));
        assert!(!operation.contains("8. Otherwise, set R"));
        let x = body.find("super::base::x_getter(vm)?").unwrap();
        let guard = body.find("if interface::realm_is_secure_context(realm)").unwrap();
        let label = body.find("label_getter(vm)?").unwrap();
        assert!(x < guard && guard < label);
        assert!(!body.contains("ignored_getter"));
    }
}
