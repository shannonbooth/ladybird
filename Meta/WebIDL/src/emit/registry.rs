/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod exposures;
mod objects;
mod serializable;
mod wrappers;

use crate::resolve::{Interface, Model};
use crate::syntax::MemberKind;
use serde_json::{Value, json};

fn interface_id(model: &Model<'_>, name: &str) -> Result<usize, String> {
    model
        .interfaces
        .get(name)
        .and_then(|interface| interface.id)
        .map(usize::from)
        .ok_or_else(|| format!("Missing ID for intrinsic {name}"))
}

enum IteratorPrototype {
    Pair,
    Async,
}

fn iterator_prototype(interface: &Interface<'_>) -> Option<IteratorPrototype> {
    interface.members.iter().find_map(|usage| match usage.member.kind {
        MemberKind::Iterable { key_type: Some(_), .. } => Some(IteratorPrototype::Pair),
        MemberKind::AsyncIterable { .. } => Some(IteratorPrototype::Async),
        _ => None,
    })
}

pub fn registry(model: &Model<'_>) -> Result<Value, String> {
    Ok(json!({
        "interface_objects": objects::interface_objects(model)?.into_string(),
        "wrapper_classes": wrappers::wrapper_classes(model)?.into_string(),
        "serializable_dispatch": serializable::serializable_dispatch(model)?.into_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::read_libweb;
    use crate::resolve::Module;
    use std::path::Path;

    #[test]
    fn libweb_registry() {
        let libweb = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Libraries/LibWeb");
        let modules = read_libweb(&libweb)
            .unwrap()
            .into_iter()
            .map(Module::parse)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let model = Model::resolve(&modules).unwrap();
        let registry = registry(&model).unwrap();
        let id = |name: &str| model.interfaces[name].id.unwrap();

        let tables = registry["interface_objects"].as_str().unwrap();
        assert_eq!(
            tables.matches("IntrinsicDefinition::").count(),
            model.interfaces.values().filter(|i| i.id.is_some()).count() + 1
        );
        assert!(tables.contains("IntrinsicDefinition::Interface(&WINDOW)"));
        assert!(!tables.contains("static WINDOW: InterfaceDefinition"));
        assert!(tables.contains("IntrinsicDefinition::Namespace(&WEB_ASSEMBLY)"));
        assert!(tables.contains(r#"namespaced_name: "WebAssembly.Module""#));
        assert!(tables.contains("define_unforgeable_members: Some(super::event::define_unforgeable_members)"));
        assert!(tables.contains("initialize: super::headers::initialize_iterator_prototype"));
        assert!(tables.contains("initialize: super::readable_stream::initialize_async_iterator_prototype"));
        let window = tables
            .split_once("static WINDOW_EXPOSED_INTERFACES:")
            .unwrap()
            .1
            .split_once("static DEDICATED_WORKER_EXPOSED_INTERFACES:")
            .unwrap()
            .0;
        assert!(window.contains(r#"name: "SVGMatrix""#));
        assert!(window.contains(r#"name: "WebKitCSSMatrix""#));
        assert!(window.contains(r#"name: "WebAssembly""#));
        assert!(!window.contains(r#"name: "Memory""#));
        assert!(!window.contains(r#"name: "WorkerLocation""#));
        assert!(window.contains(&format!(
            "accessor: legacy_factory_function_accessor::<{}>",
            id("HTMLImageElement")
        )));
        let worklet = tables.split_once("static AUDIO_WORKLET_EXPOSED_INTERFACES:").unwrap().1;
        assert!(worklet.contains(r#"name: "WorkerLocation""#));
        assert!(!worklet.contains(r#"name: "SVGMatrix""#));
        assert!(worklet.contains(r#"name: "AudioWorkletProcessor""#));

        let classes = registry["wrapper_classes"].as_str().unwrap();
        assert_eq!(
            classes.matches("_WRAPPER_HOST_CLASS: JSHostClass").count(),
            model
                .interfaces
                .values()
                .filter(|interface| interface.implemented_in_rust()
                    && interface.kind != crate::syntax::InterfaceKind::Namespace)
                .count()
        );
        assert!(classes.contains("static HEADERS_ITERATOR_HOST_CLASS:"));
        assert!(classes.contains("static READABLE_STREAM_ASYNC_ITERATOR_HOST_CLASS:"));
        assert!(!classes.contains("static WINDOW_WRAPPER_HOST_CLASS:"));
        assert!(classes.contains("web_bindings_dom_exception_wrapper_hooks"));
        assert!(classes.contains("JS_HOST_CLASS_IS_HTMLDDA"));
        let inherited = classes
            .split_once("static HTML_FORM_CONTROLS_COLLECTION_WRAPPER_LEGACY_PLATFORM_OBJECT_INFO:")
            .unwrap()
            .1
            .split_once("..LegacyPlatformObjectInfo::NONE")
            .unwrap()
            .0;
        assert!(inherited.contains("super::html_collection::web_rust_html_collection_item_value"));
        assert!(
            inherited.contains(
                "super::html_form_controls_collection::web_rust_html_form_controls_collection_named_item_value"
            )
        );

        let serializable = registry["serializable_dispatch"].as_str().unwrap();
        assert!(serializable.contains("is_exact_wrapper::<crate::web_rtc::rtc_certificate::RTCCertificate>"));
        assert!(serializable.contains("identifier: b\"Blob\""));
        assert!(!serializable.contains("identifier: b\"RTCCertificate\""));
        assert!(!serializable.contains("identifier: b\"Memory\""));
        assert!(serializable.contains(&format!(
            "matches!(interface_name, {} | {})",
            id("Memory"),
            id("RTCEncodedAudioFrame"),
        )));
    }
}
