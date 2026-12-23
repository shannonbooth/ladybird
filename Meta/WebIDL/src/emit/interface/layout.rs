/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::Interface;
use crate::bindings::layout::Event;
use crate::emit::{Arguments, Expr, Source, rust};

pub(super) fn event_interface(event: &Event) -> Source {
    let assertions = if let Some(parent) = &event.parent {
        rust! {r#"
            const _: () = assert!(
                <Implementation as interface::Inherits<$parent>>::PARENT_IS_AT_START
                    && Wrapped::<Implementation>::IMPLEMENTATION_OFFSET_IN_CELL
                        == Wrapped::<$parent>::IMPLEMENTATION_OFFSET_IN_CELL
            );
        "#}
    } else {
        Source::default()
    };
    rust! {r#"
        $assertions
        // SAFETY: Each derived event starts with its parent at the same offset in the cell.
        unsafe impl crate::dom::event::EventInterface for Implementation {}
    "#}
}

pub(super) fn direct_getters(interface: &Interface<'_>) -> Source {
    let mut result = Source::default();
    if interface.layout.direct_getters.is_empty() {
        return result;
    }

    // NB: The fast path can use the same field offset on descendants only if each parent starts at offset zero.
    if !interface.inheritance.descendants.is_empty() {
        let mut imports = Source::default();
        let mut checks = Source::default();
        for (index, descendant) in interface.inheritance.descendants.iter().enumerate() {
            let path = &descendant.implementation;
            let name = &descendant.name;
            imports.append(&rust!("use $path;"));
            let parent = match descendant.intermediate_parents.first() {
                Some(path) => path.as_str().rsplit("::").next().unwrap(),
                None => "Implementation",
            };
            let check = Expr::new(format!("<{name} as Inherits<{parent}>>::PARENT_IS_AT_START"));
            if index == 0 {
                checks.append(&rust!("$check"));
            } else {
                checks.block(4, &rust!("&& $check"));
            }
        }
        result.append(&rust! {r#"
            const SUBCLASSES_SHARE_LAYOUT: bool = {
                use crate::bindings::interface::Inherits;
                $imports

                $checks
            };
        "#});
        result.newline();
    }

    let subclasses = if interface.inheritance.descendants.is_empty() {
        Expr::new("false")
    } else {
        Expr::new("SUBCLASSES_SHARE_LAYOUT")
    };
    for (name, getter) in &interface.layout.direct_getters {
        let descriptor = &getter.descriptor;
        let field = &getter.field;
        let message = format!("Invalid [DirectGetter] field for {}.{name}", interface.name);
        let assertion = Arguments::new([
            Expr::new(format!("matches!(field.kind, {})", getter.kinds)),
            Expr::new(format!("{message:?}")),
        ]);
        result.append(&rust! {r#"
            static $descriptor: std::sync::LazyLock<libjs_rust::api::DirectGetter> =
                std::sync::LazyLock::new(|| {
                    let field = const {
                        use libweb_rust::dom::direct_getters::FieldKind::*;
                        let field = Implementation::$field;
                        assert!$assertion;
                        field
                    };
                    interface::rust_direct_getter::<Implementation>(field, $subclasses)
                });
        "#});
    }
    result
}

#[cfg(test)]
mod tests {
    use crate::bindings::Bindings;
    use crate::emit::interface::interface;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn event_layout_and_getter_descriptors_match_the_wrapper_hooks() {
        let modules = [Module::parse(SourceFile {
            path: "DOM/Event.idl".into(),
            text: "
                [ImplementedIn=Rust] interface EventTarget {};
                [ImplementedIn=Rust] interface Event {
                    [DirectGetter=event_target] readonly attribute EventTarget? target;
                    [LegacyUnforgeable, DirectGetter] readonly attribute boolean isTrusted;
                };
                [ImplementedIn=Rust] interface MouseEvent : Event {};
                [ImplementedIn=Rust] interface PointerEvent : MouseEvent {};
                [ImplementedIn=Rust] interface KeyboardEvent : Event { constructor(); };
                [ImplementedIn=Rust] interface TransformStream {
                    [CachedAccessor] readonly attribute EventTarget readable;
                    [CachedAccessor] readonly attribute EventTarget writable;
                };
            "
            .into(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let bindings = Bindings::new(&model);
        let emit = |name| interface(&bindings.interface(name).unwrap()).into_string();

        let event = emit("Event");
        assert!(event.contains("unsafe impl crate::dom::event::EventInterface for Implementation"));
        assert!(event.contains("crate::dom::event::event_of_wrapper(object)"));
        assert!(event.contains("let field = Implementation::EVENT_TARGET_GETTER;"));
        assert!(event.contains("matches!(field.kind, Pointer | CompressedPointer)"));
        assert!(event.contains("<PointerEvent as Inherits<MouseEvent>>::PARENT_IS_AT_START"));
        assert_eq!(event.matches("const SUBCLASSES_SHARE_LAYOUT:").count(), 1);
        assert!(event.contains("fn define_unforgeable_members("));
        assert!(event.contains("Some(&*IS_TRUSTED_DIRECT_GETTER)"));
        let prototype = event.split_once("fn initialize_prototype(").unwrap().1;
        assert!(!prototype.contains("isTrusted"));

        let child = emit("KeyboardEvent");
        assert!(child.contains("::PARENT_IS_AT_START"));
        assert!(child.contains("Wrapped::<Implementation>::IMPLEMENTATION_OFFSET_IN_CELL"));
        assert!(child.contains("Some(super::event::INTERFACE_NAME)"));
        assert!(!child.contains("fn define_unforgeable_members("));
        assert!(child.find(".set_is_trusted(false)").unwrap() < child.find("interface::construct_wrapper").unwrap());

        let stream = emit("TransformStream");
        assert_eq!(stream.matches("interface::define_cached_attribute(").count(), 2);
    }

    #[test]
    fn rejects_getters_with_incompatible_member_signatures() {
        for member in [
            "[DirectGetter] DOMString title();",
            "[DirectGetter] boolean test(boolean flag);",
            "[CachedAccessor] attribute boolean flag;",
            "[CachedAttribute] readonly attribute boolean flag;",
        ] {
            let modules = [Module::parse(SourceFile {
                path: "Test/Example.idl".into(),
                text: format!("[ImplementedIn=Rust] interface Example {{ {member} }};"),
            })
            .unwrap()];
            let model = Model::resolve(&modules).unwrap();
            assert!(crate::bindings::layout::layout(&model, &model.interfaces["Example"]).is_err());
        }
    }
}
