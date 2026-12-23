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
    for member in mapper.union_members(&usage.ty) {
        let name = mapper.union_variant(&member)?;
        let ty = mapper.union_member(path, &member, usage.directions.from_js)?;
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
        variants.insert(name.to_owned(), RustType::Exact(base));
    }
    let descendants = model
        .descendants
        .get(name)
        .ok_or_else(|| format!("{name} has no derived interfaces"))?;
    for &descendant in descendants {
        let child = &model.interfaces[descendant];
        if !child.implemented_in_rust() {
            return Err(format!("{path}: C++ descendant {descendant} has no Rust variant"));
        }
        let implementation = implementation_path(descendant, &child.definition.source.path);
        variants.insert(descendant.to_owned(), RustType::Exact(implementation));
    }
    Ok(variant_enum(path, &variants))
}

fn variant_enum(path: &str, variants: &IndexMap<String, RustType>) -> NativeDefinition {
    let name = Ident::new(path.rsplit("::").next().unwrap());
    let path = Path::new(path);
    let mut fields = Source::default();
    let mut arms = Source::default();
    for (variant, ty) in variants {
        let variant = Ident::new(variant);
        let ty = Type::new(ty.declaration_type());
        fields.append(&rust!("$variant($ty),"));
        arms.append(&rust!("$path::$variant(value) => $name::$variant(value),"));
    }
    let borrowed = variants.values().any(RustType::borrows_vm);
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
