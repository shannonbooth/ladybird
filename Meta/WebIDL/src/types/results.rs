/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{RustType, TypeMapper, UseSite, storage::is_promise};
use crate::names::definition_path;
use crate::resolve::{Interface, MemberUse};
use crate::syntax::{MemberKind, Type};

#[derive(Clone, Copy)]
enum GetterResult {
    Utf16,
    Animation(&'static str),
    Node(&'static str, bool),
}

use GetterResult::*;

// These producers still use a different native representation from the default for their IDL type.
const GETTER_RESULTS: &[(&str, &str, GetterResult)] = &[
    ("AnimationEvent", "animation", Animation("CSSAnimation")),
    ("TransitionEvent", "animation", Animation("CSSTransition")),
    ("CSSUnitValue", "unit", Utf16),
    ("CSSKeywordValue", "value", Utf16),
    ("CSSVariableReferenceValue", "variable", Utf16),
    ("CSSImportRule", "href", Utf16),
    ("FileSystemEntry", "name", Utf16),
    ("FileSystemEntry", "fullPath", Utf16),
    ("CompositionEvent", "data", Utf16),
    ("ElementInternals", "shadowRoot", Node("ShadowRoot", true)),
    ("ElementInternals", "form", Node("HTMLFormElement", true)),
    (
        "CanvasCaptureMediaStreamTrack",
        "canvas",
        Node("HTMLCanvasElement", false),
    ),
];

impl TypeMapper<'_, '_> {
    pub fn validate_result_policies(&self) -> Result<(), String> {
        for &(owner, name, _) in GETTER_RESULTS {
            let stale = || format!("stale result policy: expected a Rust getter for {owner}.{name}");
            let interface = self
                .model
                .interfaces
                .get(owner)
                .filter(|interface| interface.implemented_in_rust())
                .ok_or_else(stale)?;
            let mut candidates = interface.members.iter().filter(|usage| {
                matches!(&usage.member.kind, MemberKind::Attribute { name: field, is_static: false, inherit: false, .. }
                    if field == name && !usage.extended_attributes.contains("FIXME"))
            });
            let usage = candidates.next().ok_or_else(stale)?;
            if candidates.next().is_some() {
                return Err(format!("ambiguous result policy for {owner}.{name}"));
            }
            self.result(interface, usage)?;
        }
        Ok(())
    }

    pub fn result(&self, interface: &Interface<'_>, usage: &MemberUse<'_>) -> Result<RustType, String> {
        let (name, ty) = match &usage.member.kind {
            MemberKind::Attribute { name, ty, .. } => (name.as_str(), ty),
            MemberKind::Operation { name, return_type, .. } => (name.as_deref().unwrap_or("<special>"), return_type),
            _ => return Err("only attributes and operations have an IDL result".to_owned()),
        };
        let ty = self.model.resolve_type(ty);
        self.member_result(interface.name, name, usage, &ty).map_err(|error| {
            let location = usage.origin.source.location(usage.member.span.start);
            format!("{location}: {}.{name}: {error}", interface.name)
        })
    }

    fn member_result(&self, owner: &str, name: &str, usage: &MemberUse<'_>, ty: &Type) -> Result<RustType, String> {
        let attributes = &usage.extended_attributes;
        let native = self.member_type(Some(owner), ty, UseSite::Result)?;
        let operation = matches!(usage.member.kind, MemberKind::Operation { .. });
        if !operation
            && let Some(&(_, _, policy)) = GETTER_RESULTS
                .iter()
                .find(|&&(receiver, field, _)| receiver == owner && field == name)
        {
            if attributes.contains("ReturnsJSValue") {
                return Err("stale result policy: getter returns a JavaScript value".to_owned());
            }
            return self.getter_result(policy, ty, native);
        }

        if attributes.contains("ReturnsValuesOfOtherWorlds") {
            if !operation || !ty.is_named("any") || attributes.contains("CreatesPromise") {
                return Err("[ReturnsValuesOfOtherWorlds] requires an operation returning any".to_owned());
            }
            return Ok(RustType::Builtin("ValueOfOtherWorlds"));
        }
        if attributes.contains("CreatesPromise") {
            if !operation || !is_promise(ty) || attributes.contains("ReturnsJSValue") {
                return Err("[CreatesPromise] requires a promise-returning operation".to_owned());
            }
            return Ok(RustType::Builtin("()"));
        }
        if attributes.contains("ReturnsJSValue") {
            let branded = self.brands(ty)
                || matches!(&usage.member.kind, MemberKind::Operation { arguments, .. }
                    if arguments.iter().any(|arg| self.brands(&arg.ty)));
            return Ok(RustType::Builtin(if branded { "Value<'w>" } else { "Value" }));
        }
        Ok(native)
    }

    fn getter_result(&self, policy: GetterResult, ty: &Type, native: RustType) -> Result<RustType, String> {
        let (expected, nullable) = match policy {
            Utf16 => ("USVString", false),
            Animation(name) => (name, true),
            Node(name, nullable) => (name, nullable),
        };
        if !ty.is_named(expected) || ty.nullable != nullable {
            let suffix = if nullable { "?" } else { "" };
            return Err(format!("stale result policy: expected {expected}{suffix}"));
        }
        let result = match policy {
            Utf16 => RustType::Builtin("Utf16String"),
            Animation(name) => {
                if !self
                    .model
                    .interfaces
                    .get(name)
                    .is_some_and(Interface::implemented_in_rust)
                    || !self
                        .model
                        .interfaces
                        .get("Animation")
                        .is_some_and(Interface::implemented_in_rust)
                    || !self
                        .model
                        .descendants
                        .get("Animation")
                        .is_some_and(|children| children.contains(&name))
                {
                    return Err(format!("expected {name} to be a Rust Animation"));
                }
                let base = &self.model.interfaces["Animation"];
                RustType::Polymorphic(definition_path("AnyAnimation", &base.definition.source.path))
            }
            Node(class, _) => {
                if self
                    .model
                    .interfaces
                    .get(class)
                    .is_none_or(Interface::implemented_in_rust)
                    || !self
                        .model
                        .descendants
                        .get("Node")
                        .is_some_and(|children| children.contains(&class))
                {
                    return Err(format!("expected {class} to be an external Node"));
                }
                RustType::DomNode {
                    class: class.to_owned(),
                }
            }
        };
        let result = if nullable { result.optional() } else { result };
        if result == native {
            return Err("redundant result policy".to_owned());
        }
        Ok(result)
    }
}
