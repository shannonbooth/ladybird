/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{NativeDefinition, check_function, with_lifetime};
use crate::emit::{Ident, Path, Source, Type, rust};
use crate::names::implementation_path;
use crate::types::{RustType, TypeMapper};
use crate::usage::UnionUse;
use indexmap::IndexMap;

pub(super) fn union(mapper: &TypeMapper<'_, '_>, path: &str, usage: &UnionUse) -> Result<NativeDefinition, String> {
    let mut variants = IndexMap::new();
    if mapper.classify_union(&usage.ty)?.nullable {
        variants.insert("Null".to_owned(), None);
    }
    for member in mapper.union_members(&usage.ty) {
        let name = mapper.union_variant(&member)?;
        let ty = if member.is_named("undefined") {
            None
        } else {
            Some(mapper.union_member(&member, usage.directions.from_js)?)
        };
        if variants.insert(name.clone(), ty).is_some() {
            return Err(format!("{path}: duplicate union variant {name}"));
        }
    }
    Ok(variant_enum(path, &variants))
}

pub(super) fn family(mapper: &TypeMapper<'_, '_>, path: &str, name: &str) -> Result<NativeDefinition, String> {
    let model = mapper.model;
    let interface = &model.interfaces[name];
    let base = implementation_path(name, &interface.definition.source.path);
    if name == "Event" {
        let path = Path::new(path);
        let event = Path::new(base);
        let source = rust!("pub(crate) struct AnyEvent(crate::bindings::interface::Ref<$event>);");
        let check = rust! {r#"
            fn check(value: AnyEvent) -> $path {
                value.0.into()
            }

            fn as_event(value: &$path) -> &$event {
                value
            }
        "#};
        return Ok(NativeDefinition { source, check });
    }

    let mut variants = IndexMap::new();
    if !matches!(name, "PerformanceEntry" | "FileSystemEntry") {
        variants.insert(name.to_owned(), Some(RustType::Exact(base)));
    }
    let descendants = model
        .descendants
        .get(name)
        .ok_or_else(|| format!("{name} has no derived interfaces"))?;
    for &descendant in descendants {
        let child = &model.interfaces[descendant];
        let implementation = implementation_path(descendant, &child.definition.source.path);
        variants.insert(descendant.to_owned(), Some(RustType::Exact(implementation)));
    }
    Ok(variant_enum(path, &variants))
}

fn variant_enum(path: &str, variants: &IndexMap<String, Option<RustType>>) -> NativeDefinition {
    let name = Ident::new(path.rsplit("::").next().unwrap());
    let path = Path::new(path);
    let mut fields = Source::default();
    let mut arms = Source::default();
    for (variant, ty) in variants {
        let variant = Ident::new(variant);
        if let Some(ty) = ty {
            let ty = Type::new(ty.declaration_type());
            fields.append(&rust!("$variant($ty),"));
            arms.append(&rust!("$path::$variant(value) => $name::$variant(value),"));
        } else {
            fields.append(&rust!("$variant,"));
            arms.append(&rust!("$path::$variant => $name::$variant,"));
        }
    }
    let borrowed = variants.values().flatten().any(RustType::borrows_vm);
    let ty = with_lifetime(name.as_str(), borrowed);
    let source = rust! {r#"
        pub(crate) enum $ty {
            $fields
        }
    "#};
    let body = rust! {r#"
        match value {
            $arms
        }
    "#};
    let check = check_function(&path, &ty, borrowed, &body);
    NativeDefinition { source, check }
}

#[cfg(test)]
mod tests {
    use crate::emit::declarations::declaration;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};
    use crate::types::TypeMapper;

    #[test]
    fn union_declarations_keep_null_and_undefined_distinct() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Sink.idl".to_owned(),
            text: "
                callback interface Handler { undefined notify(); };
                typedef (DOMString or bigint) Scalar;
                typedef (Scalar? or FrozenArray<long> or undefined) Input;
                typedef (Handler or async_sequence<long> or DataView) Output;
                [ImplementedIn=Rust] interface Sink { Output convert(Input value); };
            "
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let input = declaration(&model, &mapper, "Input").unwrap();
        let input = input.as_str();
        assert!(input.contains("Null,"));
        assert!(input.contains("Undefined,"));
        assert!(input.contains("DOMString(ak::Utf16String)"));
        assert!(input.contains("BigInt(libjs_rust::api::Gc<libjs_rust::api::BigInt>)"));
        assert!(input.contains("FrozenArray(crate::bindings::conversions::FrozenArray)"));
        let output = declaration(&model, &mapper, "Output").unwrap();
        let output = output.as_str();
        assert!(output.contains("Handler(crate::bindings::callback::CallbackInterface)"));
        assert!(output.contains("AsyncSequence(crate::bindings::async_sequence::AsyncSequence<i32>)"));
        assert!(output.contains("DataView(libjs_rust::api::Gc<libjs_rust::api::DataView>)"));
    }

    #[test]
    fn families_include_concrete_variants_and_retain_event_handles() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Sink.idl".to_owned(),
            text: r#"
                [ImplementedIn=Rust] interface Base {};
                [ImplementedIn=Rust] interface Child : Base {};
                [ImplementedIn=Rust] interface Event {};
                [ImplementedIn=Rust] interface Sink { Event convert(Base value); };
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let base = declaration(&model, &mapper, "AnyBase").unwrap();
        assert!(
            base.as_str()
                .contains("Base(crate::bindings::interface::Ref<crate::example::sink::Base>)")
        );
        assert!(
            base.as_str()
                .contains("Child(crate::bindings::interface::Ref<crate::example::sink::Child>)")
        );
        let event = declaration(&model, &mapper, "AnyEvent").unwrap();
        assert!(
            event
                .as_str()
                .contains("struct AnyEvent(crate::bindings::interface::Ref<crate::example::sink::Event>)")
        );
    }

    #[test]
    fn undefined_does_not_change_a_collection_members_storage() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Sink.idl".to_owned(),
            text: "
                typedef (sequence<bigint> or undefined) Numbers;
                typedef (undefined or FrozenArray<long>) Values;
                [ImplementedIn=Rust] interface Sink { Numbers convert(Values values); };
            "
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let numbers = declaration(&model, &mapper, "Numbers").unwrap();
        assert!(numbers.as_str().contains("enum Numbers<'vm>"));
        assert!(numbers.as_str().contains("Sequence(libjs_rust::api::MarkedVec<'vm,"));
        assert!(numbers.as_str().contains("Undefined,"));
        let values = declaration(&model, &mapper, "Values").unwrap();
        assert!(
            values
                .as_str()
                .contains("FrozenArray(crate::bindings::conversions::FrozenArray)")
        );
    }

    #[test]
    fn union_declarations_keep_sequence_roots_and_output_only_buffers() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Sink.idl".to_owned(),
            text: r#"
                [ImplementedIn=Rust] interface Item {};
                typedef (DOMString or sequence<Item>) Input;
                typedef (DOMString or ArrayBuffer) Output;
                [ImplementedIn=Rust] interface Sink { Output convert(Input value); };
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let input = declaration(&model, &mapper, "Input").unwrap();
        assert!(input.as_str().contains("enum Input<'vm>"));
        assert!(input.as_str().contains("Sequence(libjs_rust::api::MarkedVec<'vm,"));
        let output = declaration(&model, &mapper, "Output").unwrap();
        assert!(
            output
                .as_str()
                .contains("ArrayBuffer(crate::bindings::world::StoredValue)")
        );
    }
}
