/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::TypeMapper;
use crate::names::implementation_path;
use crate::resolve::{Interface, MemberUse};
use crate::syntax::{Argument, AttributeModifier, MemberKind};
use serde_json::{Value, json};

impl TypeMapper<'_, '_> {
    pub fn coverage(&self) -> Result<Value, String> {
        let mut interfaces = serde_json::Map::new();
        for interface in self
            .model
            .interfaces
            .values()
            .filter(|i| self.model.rust_binding(i).is_ok())
        {
            let path = implementation_path(interface.name, &interface.definition.source.path);
            let mut members = Vec::new();
            for usage in &interface.members {
                if usage.extended_attributes.contains("FIXME") {
                    continue;
                }
                let mut row = self.member_coverage(interface, usage)?;
                row["location"] = json!(usage.location());
                row["idl"] = json!(usage.text());
                members.push(row);
            }
            interfaces.insert(
                interface.name.to_owned(),
                json!({"implementation": path, "members": members}),
            );
        }
        Ok(Value::Object(interfaces))
    }

    fn member_coverage(&self, interface: &Interface<'_>, usage: &MemberUse<'_>) -> Result<Value, String> {
        let attributes = &usage.extended_attributes;
        let source = usage.origin.source;
        let arguments = |arguments: &[Argument]| {
            arguments
                .iter()
                .map(|arg| {
                    let ty = self.parameter(arg).map_err(|error| {
                        let location = source.location(arg.span.start);
                        format!("{location}: {} argument {}: {error}", interface.name, arg.name)
                    })?;
                    Ok(json!({"name": arg.name, "type": ty.to_string()}))
                })
                .collect::<Result<Vec<_>, String>>()
        };
        Ok(match &usage.member.kind {
            MemberKind::Constructor { arguments: args } => json!({
                "kind": "constructor", "arguments": arguments(args)?, "result": "impl ConstructedObject<Self>"
            }),
            MemberKind::Attribute {
                name,
                ty,
                readonly,
                modifier,
            } => {
                let resolved = self.model.resolve_type(ty);
                if resolved.observable_array_element().is_some() {
                    return Ok(json!({"kind": "observable array", "name": name}));
                }
                if resolved.is_event_handler() {
                    let setter = attributes
                        .contains("ImplementedAs")
                        .then_some("crate::bindings::world::Value<'_>");
                    return Ok(json!({"kind": "event handler", "name": name, "setter": setter}));
                }
                let mut row =
                    json!({"kind": "attribute", "name": name, "static": *modifier == AttributeModifier::Static});
                if *modifier != AttributeModifier::Inherit {
                    row["result"] = json!(self.result(interface, usage)?.native_type().to_string());
                }
                if !readonly {
                    let ty = self.setter(ty).map_err(|error| {
                        let location = source.location(ty.span.start);
                        format!("{location}: {}.{name} setter: {error}", interface.name)
                    })?;
                    row["setter"] = json!(ty.to_string());
                }
                row
            }
            MemberKind::Operation {
                name,
                arguments: args,
                is_static,
                special,
                ..
            } => {
                let result = self.result(interface, usage)?;
                json!({
                    "kind": "operation", "name": name, "static": is_static, "special": special.map(|kind| format!("{kind:?}")),
                    "arguments": arguments(args)?, "result": result.native_type().to_string(),
                    "creates_promise": matches!(result, super::Return::CreatesPromise)
                })
            }
            MemberKind::Stringifier => json!({"kind": "stringifier", "result": "ak::Utf16String"}),
            MemberKind::AsyncIterable { arguments: args, .. } => {
                json!({"kind": "async iterable", "arguments": arguments(args)?})
            }
            MemberKind::Iterable { .. } => json!({"kind": "iterable"}),
            MemberKind::Setlike { .. } => json!({"kind": "setlike"}),
            MemberKind::Maplike { .. } => json!({"kind": "maplike"}),
            MemberKind::Constant { .. } => json!({"kind": "constant"}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::{Model, Module};

    #[test]
    fn report_uses_the_native_signature_for_promise_results() {
        let modules = [Module::fixture(
            "Example/Fixture.idl",
            "[ImplementedIn=Rust] interface Test {
                [ReturnsJSValue] Promise<undefined> wait();
                [CreatesPromise] Promise<undefined> start();
            };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let coverage = TypeMapper::new(&model).coverage().unwrap();
        let members = &coverage["Test"]["members"];
        assert_eq!(members[0]["result"], "crate::bindings::world::Promise<'_>");
        assert_eq!(members[0]["creates_promise"], false);
        assert_eq!(members[1]["result"], "()");
        assert_eq!(members[1]["creates_promise"], true);
    }

    #[test]
    fn report_keeps_each_overload_and_skips_placeholder_members() {
        let modules = [Module::fixture(
            "Example/Fixture.idl",
            "[ImplementedIn=Rust] interface Test {
                undefined run(long arg);
                undefined run(DOMString arg);
            };
            [ImplementedIn=Rust] interface Incomplete {
                [FIXME] Unknown later();
            };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let coverage = TypeMapper::new(&model).coverage().unwrap();
        let members = &coverage["Test"]["members"];
        assert_eq!(members[0]["arguments"][0]["type"], "i32");
        assert_eq!(members[1]["arguments"][0]["type"], "ak::Utf16String");
        assert_eq!(coverage["Incomplete"]["members"], json!([]));
    }
}
