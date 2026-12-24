/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod attributes;
pub(crate) mod collections;
mod json;
mod layout;
mod objects;
mod operations;
mod properties;
mod reflect;

use indexmap::IndexSet;

use crate::emit::argument::branded_arguments;
use crate::emit::member::{Operation, create_operation_function};
use crate::emit::{Expr, Ident, Path, Return, Source, Target, rust};
use crate::names::{local_name, module_name, rust_identifier};
use crate::resolve::{self, MemberUse, Model};
use crate::syntax::{Argument, ExtendedAttributes, InterfaceKind, MemberKind, Type, TypeKind};
use crate::types::TypeMapper;
use objects::{Constructor, Interface, Property};
use properties::Exposure;

fn member_target<'a>(
    receiver: &resolve::Interface<'_>,
    attributes: &ExtendedAttributes,
    name: &'a str,
    is_static: bool,
) -> Target<'a> {
    if is_static || receiver.kind == InterfaceKind::Namespace {
        Target::Static(name)
    } else if attributes.contains("NeedsCallerRealm") {
        Target::InstanceInCallerRealm(name)
    } else {
        Target::Instance(name)
    }
}

fn check_attributes(attributes: &ExtendedAttributes, supported: &[&str]) -> Result<(), String> {
    for attribute in &attributes.0 {
        if !supported.contains(&attribute.name.as_str()) {
            return Err(format!("unsupported [{}]", attribute.name));
        }
    }
    Ok(())
}

fn method_name(attributes: &ExtendedAttributes, name: &str) -> Result<String, String> {
    let name = attributes.get("ImplementedAs").unwrap_or(name);
    if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || name == "_"
    {
        return Err(format!("invalid Rust method name {name:?}"));
    }
    Ok(rust_identifier(name))
}

fn stem(name: &str) -> &str {
    let name = name.strip_prefix("r#").unwrap_or(name);
    name.strip_suffix('_').unwrap_or(name)
}

pub struct Bindings<'a> {
    pub model: &'a Model<'a>,
    pub mapper: TypeMapper<'a, 'a>,
}

impl<'a> Bindings<'a> {
    pub fn new(model: &'a Model<'a>) -> Self {
        Self {
            model,
            mapper: TypeMapper::new(model),
        }
    }

    fn result(&self, receiver: &resolve::Interface<'_>, usage: &MemberUse<'_>, ty: &Type) -> Result<Return, String> {
        let native = self.mapper.result(receiver, usage)?;
        let ty = self.model.resolve_type(ty);
        if matches!(&ty.kind, TypeKind::Parameterized { name, .. } if name == "Promise") {
            if ty.nullable {
                return Err("nullable promise".into());
            }
            if usage.extended_attributes.contains("CreatesPromise") {
                return Ok(Return::CreatesPromise);
            }
            return Ok(Return::Promise);
        }
        if ty.is_named("undefined") {
            return Ok(Return::Undefined);
        }
        let conversion = if usage.extended_attributes.contains("ReturnsValuesOfOtherWorlds") {
            rust!("Ok(result.into_value_for_script())")
        } else if usage.extended_attributes.contains("ReturnsJSValue") {
            if matches!(native, crate::types::RustType::Builtin("Value<'w>")) {
                rust!("Ok(cx.return_value(result))")
            } else {
                rust!("Ok(result)")
            }
        } else if ty.is_named("any") || ty.is_named("object") {
            rust!("Ok(cx.return_value(result))")
        } else if ty.is_frozen_array() && matches!(usage.member.kind, MemberKind::Attribute { .. }) {
            rust!("result.to_js(cx)")
        } else {
            crate::emit::declarations::to_js(&self.mapper, &ty, &Expr::new("result"))?
        };
        Ok(Return::Value(crate::emit::Type::new(native.local_type()), conversion))
    }

    pub fn interface(&self, name: &str) -> Result<Source, String> {
        self.interface_with_members(name).map(|(source, _)| source)
    }

    pub(crate) fn interface_with_members(&self, name: &str) -> Result<(Source, Vec<String>), String> {
        let receiver = self
            .model
            .interfaces
            .get(name)
            .ok_or_else(|| format!("unknown interface {name}"))?;
        let location = receiver
            .definition
            .source
            .location(receiver.definition.declaration.span.start);
        let binding = self
            .model
            .rust_binding(receiver)
            .map_err(|error| format!("{location}: {name}: {error}"))?;
        if !matches!(receiver.kind, InterfaceKind::Interface | InterfaceKind::Namespace) {
            return Err(format!("{location}: {name}: unsupported {:?}", receiver.kind));
        }
        let interface_attributes: &[&str] = if receiver.kind == InterfaceKind::Namespace {
            &["ImplementedIn", "Exposed", "WithInitializer"]
        } else {
            &[
                "ImplementedIn",
                "Exposed",
                "Global",
                "SecureContext",
                "Experimental",
                "NavigatorCompatibilityMode",
                // The shared registries still own exposure, serialization and wrapper identity.
                "Serializable",
                "Transferable",
                "NotSharedAcrossWorlds",
                "LegacyNamespace",
                "LegacyWindowAlias",
                "LegacyNoInterfaceObject",
                "LegacyUnenumerableNamedProperties",
                "LegacyOverrideBuiltIns",
                "DefinesAsyncIteratorReturn",
            ]
        };
        check_attributes(&receiver.extended_attributes, interface_attributes)
            .map_err(|error| format!("{location}: {name}: {error}"))?;
        let mut output = Interface {
            idl: receiver,
            module: Ident::new(module_name(name)),
            functions: IndexSet::new(),
            host_members: Default::default(),
            inheritance: crate::inheritance::inheritance(self.model, receiver)
                .map_err(|error| format!("{location}: {name}: {error}"))?,
            layout: layout::layout(self.model, receiver),
            collections: Default::default(),
            natives: Source::default(),
            properties: Vec::new(),
            constructors: Vec::new(),
        };
        for (index, usage) in receiver.members.iter().enumerate() {
            let result = match binding.overloads.get(&index) {
                Some(group) => self.operation(usage, group, &mut output),
                None => self.member(usage, &mut output),
            };
            result.map_err(|error| {
                let source = usage.origin.source;
                let span = usage.member.span;
                let location = source.location(span.start);
                format!("{location}: {name}: {error} in {}", &source.text[span.start..span.end])
            })?;
        }
        self.collections(&mut output)?;
        if receiver.name == "CSSStyleProperties" {
            output.append_native(&crate::emit::member::css_property_accessors());
        }
        if output.layout.location {
            if !output.functions.contains("href_setter") || !output.functions.contains("replace_function") {
                return Err("Location lacks a cross-origin property callback".into());
            }
            output.append_native(&rust! {r#"
                pub(crate) fn cross_origin_function(
                    identifier: &str,
                    kind: SecurityCheckType,
                ) -> libjs_rust::api::RawNativeFunctionPointer {
                    match (identifier, kind) {
                        ("href", SecurityCheckType::Setter) => web_native!(href_setter),
                        ("replace", SecurityCheckType::Method) => web_native!(replace_function),
                        _ => unreachable!("{identifier} is no cross-origin property of a Location"),
                    }
                }
            "#});
        }
        let source = objects::module(&self.mapper, &output)?;
        Ok((source, output.host_members.into_values().collect()))
    }

    fn member(&self, usage: &MemberUse<'a>, output: &mut Interface<'a>) -> Result<(), String> {
        let attributes = &usage.extended_attributes;
        match &usage.member.kind {
            MemberKind::Attribute { name, .. } if attributes.contains("FIXME") => {
                output.properties.push(Property::UnimplementedAttribute { name });
            }
            MemberKind::Constant { name, ty, value } => {
                check_attributes(attributes, &[])?;
                let TypeKind::Named(ty) = self.model.resolve_type(ty).kind else {
                    return Err("unsupported constant type".into());
                };
                let value = crate::integer::integer_value(&ty, value)?;
                output.properties.push(Property::Constant { name, value });
            }
            MemberKind::Attribute { .. } => self.attribute(usage, output)?,
            MemberKind::Stringifier
            | MemberKind::Maplike { .. }
            | MemberKind::Setlike { .. }
            | MemberKind::Iterable { .. }
            | MemberKind::AsyncIterable { .. }
            | MemberKind::Constructor { .. }
            | MemberKind::Operation { .. } => {}
        }
        Ok(())
    }
}

impl Interface<'_> {
    fn host_entry<'a>(
        &mut self,
        target: Target<'a>,
        attributes: &ExtendedAttributes,
        function: &Ident,
        steps: &Ident,
        kind: &str,
    ) -> Target<'a> {
        use crate::emit::{HostReceiver, Literal};
        let Target::Instance(name) = target else { return target };
        if self.layout.location
            || [
                "CreatesPromise",
                "Default",
                "LegacyUnforgeable",
                "ReturnsValuesOfOtherWorlds",
            ]
            .iter()
            .any(|name| attributes.contains(name))
        {
            return target;
        }

        let receiver = self.layout.receiver;
        let how = match receiver {
            HostReceiver::Exact => "implementation",
            HostReceiver::Inline => "inline",
            HostReceiver::Indirect => "receiver",
        };
        let wrapper = Ident::new(crate::names::wrapper_host_class(self.idl.name));
        let how = Ident::new(how);
        let kind = Ident::new(kind);
        let id = Literal(name);
        let stem = function.as_str().strip_suffix("_function").unwrap_or(function.as_str());
        let record = Ident::new(format!("{}_MEMBER", stem.to_ascii_uppercase()));
        let native = Ident::new(format!("{}_NATIVE", function.as_str().to_ascii_uppercase()));
        let entry = Ident::new(format!("{stem}_entry"));
        self.host_members.insert(function.to_string(), record.to_string());
        self.append_native(&rust! {r#"
            host_member!($record, $native, $entry, $wrapper $how, $kind, Implementation::NAME, $id,
                |vm, cx, implementation| { $steps(vm, implementation, cx) }
            );
        "#});
        Target::Host(name, receiver)
    }

    fn native(&self, function: &Ident) -> Expr {
        if self.host_members.contains_key(function.as_str()) {
            Expr::new(format!("{}_NATIVE", function.as_str().to_ascii_uppercase()))
        } else {
            Expr::new(format!("web_native!({function})"))
        }
    }

    fn add_native(&mut self, function: &Ident, source: Source) -> Result<(), String> {
        if !self.functions.insert(function.to_string()) {
            return Err(format!("overloaded or duplicate function {function}"));
        }
        self.append_native(&source);
        Ok(())
    }

    fn append_native(&mut self, source: &Source) {
        if !self.natives.is_empty() {
            self.natives.newline();
        }
        self.natives.append(source);
    }
}
