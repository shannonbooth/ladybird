/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Ident, Path, Source, rust};
use crate::names::implementation_path;
use crate::types::TypeMapper;

pub(super) fn layout(mapper: &TypeMapper<'_, '_>, base: &Path, descendants: &[&str]) -> Result<Source, String> {
    let mut imports = Source::default();
    let mut checks = Source::default();
    for &name in descendants {
        let child = &mapper.model.interfaces[name];
        if !child.implemented_in_rust() {
            return Err(format!("cannot borrow a Rust base of {name} implemented in C++"));
        }
        let path = Path::new(implementation_path(name, &child.definition.source.path));
        let parent = Ident::new(child.parent.expect("a descendant has a parent"));
        let child = Ident::new(name);
        imports.append(&rust!("use $path;"));
        checks.append(&rust! {r#"
            assert!(<$child as Inherits<$parent>>::PARENT_IS_AT_START);
            assert!(Wrapped::<$child>::IMPLEMENTATION_OFFSET_IN_CELL == Wrapped::<$parent>::IMPLEMENTATION_OFFSET_IN_CELL);
        "#});
    }
    Ok(rust! {r#"
        const _: () = {
            use crate::bindings::interface::{Inherits, Wrapped};
            use $base;
            $imports

            $checks
        };
        // SAFETY: Each subclass starts with its parent at the same offset in the cell.
        unsafe impl crate::bindings::interface::InlineSubclasses for $base {}
    "#})
}

#[cfg(test)]
mod tests {
    use crate::emit::Bindings;
    use crate::emit::declarations::{definitions, polymorphic_from_js};
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};
    use crate::types::TypeMapper;
    use crate::usage::DefinitionUsage;

    #[test]
    fn borrowing_checks_every_edge_and_does_not_change_return_types() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: r#"
                [ImplementedIn=Rust] interface DOMMatrixReadOnly {};
                [ImplementedIn=Rust] interface DOMMatrix : DOMMatrixReadOnly {};
                [ImplementedIn=Rust] interface Child : DOMMatrix {};
                [ImplementedIn=Rust] interface Sink {
                    DOMMatrixReadOnly copy(DOMMatrixReadOnly input);
                };
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let usage = DefinitionUsage::collect(&mapper).unwrap();
        let shared = definitions(&mapper, &usage).unwrap().into_string();
        assert!(shared.contains("<DOMMatrix as Inherits<DOMMatrixReadOnly>>::PARENT_IS_AT_START"));
        assert!(shared.contains("<Child as Inherits<DOMMatrix>>::PARENT_IS_AT_START"));
        assert_eq!(shared.matches("IMPLEMENTATION_OFFSET_IN_CELL").count(), 4);
        assert_eq!(
            shared
                .matches("unsafe impl crate::bindings::interface::InlineSubclasses")
                .count(),
            1
        );
        assert!(usage.polymorphic_families(&mapper).unwrap().is_empty());
        let sink = Bindings::new(&model).interface("Sink").unwrap().into_string();
        assert!(sink.contains("Receiver<crate::example::fixture::DOMMatrixReadOnly> as conversions::FromJs"));
        assert!(
            sink.contains("let result: crate::bindings::interface::Ref<crate::example::fixture::DOMMatrixReadOnly>")
        );
        assert!(!sink.contains("AnyDOMMatrixReadOnly"));
    }

    #[test]
    fn borrowing_requires_every_subclass_to_have_a_rust_layout() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "[ImplementedIn=Rust] interface FileSystemHandle {}; interface Other : FileSystemHandle {};"
                .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        assert!(
            polymorphic_from_js(&mapper, "FileSystemHandle")
                .unwrap_err()
                .contains("Other")
        );
    }
}
