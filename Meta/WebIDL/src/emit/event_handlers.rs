/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Arguments, Expr, Ident, Source, rust};
use crate::names::module_name;
use crate::resolve::Model;
use crate::syntax::MemberKind;

fn event_type<'a>(interface: &str, name: &'a str) -> &'a str {
    match (interface, name) {
        ("SVGAnimationElement", "onbegin") => "beginEvent",
        ("SVGAnimationElement", "onend") => "endEvent",
        ("SVGAnimationElement", "onrepeat") => "repeatEvent",
        (_, "onwebkitanimationend") => "webkitAnimationEnd",
        (_, "onwebkitanimationiteration") => "webkitAnimationIteration",
        (_, "onwebkitanimationstart") => "webkitAnimationStart",
        (_, "onwebkittransitionend") => "webkitTransitionEnd",
        _ => name.strip_prefix("on").unwrap(),
    }
}

pub fn event_handler_attributes(model: &Model<'_>) -> Source {
    let mut entries = Source::default();
    let mut number = 0usize;
    for interface in model.interfaces.values() {
        let stack = model.inheritance_stack(interface);
        if interface.implemented_in_rust() || !stack.iter().any(|base| base.name == "EventTarget") {
            continue;
        }
        let is_element = stack.iter().any(|base| base.name == "Element");
        let receiver = match interface.name {
            name if stack.iter().any(|base| base.name == "Node") => Expr::new(format!("Node(C::{name})")),
            "Window" => Expr::new("Window"),
            name @ ("WorkerGlobalScope"
            | "DedicatedWorkerGlobalScope"
            | "SharedWorkerGlobalScope"
            | "ServiceWorkerGlobalScope") => {
                let flag = module_name(name).to_ascii_uppercase();
                Expr::new(format!("GlobalScope(F::EVENT_TARGET_IS_{flag})"))
            }
            _ => Expr::new("Object"),
        };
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
            let ty = model.resolve_type(ty);
            if !ty.is_event_handler() || !ty.nullable || !name.starts_with("on") {
                continue;
            }
            if !usage
                .extended_attributes
                .0
                .iter()
                .all(|attr| matches!(attr.name.as_str(), "Exposed" | "LegacyLenientThis" | "SecureContext"))
            {
                continue;
            }
            let owner = match (interface.name, usage.origin.declaration.name.as_str(), name.as_str()) {
                ("HTMLElement", "GlobalEventHandlers", _) => "HTMLElement",
                (_, "WindowEventHandlers", _) if is_element => "BodyOrFrameSet",
                ("DedicatedWorkerGlobalScope", _, "onmessage") => "DedicatedWorkerGlobalScopeMessage",
                _ => "Object",
            };
            let owner = Ident::new(owner);
            let event_type = event_type(interface.name, name);
            let args = Arguments::new([
                receiver.clone(),
                Expr::new(format!("{:?}", interface.name)),
                Expr::new(format!("{name:?}")),
                Expr::new(format!("{event_type:?}")),
                Expr::new(format!("O::{owner}")),
            ]);
            if usage.extended_attributes.contains("LegacyLenientThis") {
                entries.append(&rust!("$number => E::new$args.with_legacy_lenient_this(),"));
            } else {
                entries.append(&rust!("$number => E::new$args,"));
            }
            number += 1;
        }
    }

    rust! {r#"
        pub(crate) mod event_handler_attributes {
            use crate::bindings::event_handlers::EventHandlerReceiver::{GlobalScope, Node, Object, Window};
            use crate::bindings::event_handlers::{
                EventHandlerAttribute as E, EventHandlerOwner as O, event_handler_attributes,
            };
            use libweb_rust::dom::event_target as F;
            use libweb_rust::dom::node_class::NodeClassId as C;

            event_handler_attributes! {
                $entries
            }
        }
    "#}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    #[test]
    fn event_names_preserve_case_and_special_svg_mappings() {
        assert_eq!(event_type("Element", "onwebkitanimationstart"), "webkitAnimationStart");
        assert_eq!(event_type("SVGAnimationElement", "onend"), "endEvent");
        assert_eq!(event_type("Window", "onend"), "end");
    }

    #[test]
    fn only_eligible_external_handlers_consume_numbers() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "
                callback EventHandlerNonNull = undefined ();
                typedef EventHandlerNonNull? EventHandler;
                interface EventTarget {};
                [ImplementedIn=Rust] interface Port : EventTarget { attribute EventHandler onmessage; };
                interface DedicatedWorkerGlobalScope : EventTarget {
                    [FIXME] attribute EventHandler onerror;
                    [LegacyLenientThis] attribute EventHandler onmessage;
                };
            "
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let table = event_handler_attributes(&model).into_string();
        assert!(table.contains("0 => E::new("));
        assert!(table.contains("O::DedicatedWorkerGlobalScopeMessage"));
        assert!(table.contains(".with_legacy_lenient_this()"));
        assert!(!table.contains("1 =>"));
    }
}
