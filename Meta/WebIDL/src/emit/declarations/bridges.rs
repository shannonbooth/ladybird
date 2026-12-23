/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Ident, Path, Source, rust};
use crate::names::{implementation_path, module_name};
use crate::resolve::Interface;
use crate::syntax::InterfaceKind;
use crate::types::TypeMapper;
use crate::usage::DefinitionUsage;

pub fn cpp_interface_names(mapper: &TypeMapper<'_, '_>, usage: &DefinitionUsage) -> Result<Source, String> {
    if usage.cpp_interfaces_named_by_rust.is_empty() {
        return Ok(Source::default());
    }
    let mut constants = Source::default();
    let mut names = usage.cpp_interfaces_named_by_rust.iter().collect::<Vec<_>>();
    names.sort_unstable();
    for name in names {
        let interface = mapper
            .model
            .interfaces
            .get(name.as_str())
            .filter(|interface| !interface.implemented_in_rust());
        let id = interface
            .and_then(|interface| interface.id)
            .ok_or_else(|| format!("no C++ interface ID for {name}"))?;
        let id = usize::from(id);
        let constant = Ident::new(module_name(name).to_ascii_uppercase());
        constants.append(&rust!("pub(crate) const $constant: u16 = $id;"));
    }
    Ok(rust! {r#"
        pub(crate) mod cpp_interface_names {
            $constants
        }
    "#})
}

fn implementation(interface: &Interface<'_>) -> Path {
    Path::new(implementation_path(interface.name, &interface.definition.source.path))
}

pub fn wrap_for_cpp(mapper: &TypeMapper<'_, '_>, usage: &DefinitionUsage) -> Result<Source, String> {
    let model = mapper.model;
    let mut wrapped = usage.rust_interfaces_named_by_cpp.clone();
    for interface in model
        .interfaces
        .values()
        .filter(|interface| interface.implemented_in_rust())
    {
        if model
            .inheritance_stack(interface)
            .iter()
            .any(|base| !base.implemented_in_rust())
        {
            wrapped.insert(interface.name.to_owned());
        }
    }
    wrapped.sort_unstable();
    let mut arms = Source::default();
    for name in &wrapped {
        let interface = model
            .interfaces
            .get(name.as_str())
            .filter(|interface| interface.kind == InterfaceKind::Interface && interface.implemented_in_rust())
            .ok_or_else(|| format!("cannot wrap {name} as a Rust interface"))?;
        let module = Ident::new(module_name(name));
        let path = implementation(interface);
        if let Some(descendants) = model.descendants.get(name.as_str()) {
            if model
                .inheritance_stack(interface)
                .iter()
                .any(|ancestor| ancestor.name == "Event")
            {
                arms.append(&rust! {r#"
                    $module::INTERFACE_NAME => {
                        // SAFETY: The caller passes the live cell of an event.
                        crate::dom::event::AnyEvent::of_cell(unsafe { &*cell.cast() }).wrap(cx)
                    }
                "#});
                continue;
            }

            let mut candidates = Source::default();
            for candidate in std::iter::once(interface).chain(descendants.iter().map(|name| &model.interfaces[name])) {
                if !candidate.implemented_in_rust() {
                    return Err(format!("cannot wrap C++ descendant {} of {name}", candidate.name));
                }
                let ty = implementation(candidate);
                candidates.append(&rust! {r#"
                    // SAFETY: The caller passes a live cell.
                    if let Some(object) = unsafe { cell_if_abi::<$ty>(cell) } {
                        break 'wrapper wrap(cx, object);
                    }
                "#});
            }
            arms.append(&rust! {r#"
                $module::INTERFACE_NAME => 'wrapper: {
                    $candidates
                    unreachable!("expected a cell of the interface or one of its descendants")
                }
            "#});
        } else {
            arms.append(&rust! {r#"
                $module::INTERFACE_NAME => {
                    // SAFETY: The caller passes the cell of an object of the interface.
                    wrap(cx, unsafe { cell_from_abi::<$path>(cell) })
                }
            "#});
        }
    }
    let body = if wrapped.is_empty() {
        rust! {r#"
            let _ = (realm, interface_name, cell);
            unreachable!("C++ names no Rust interfaces")
        "#}
    } else {
        rust! {r#"
            use crate::bindings::CallContext;
            #[allow(unused_imports)]
            use crate::bindings::interface::{cell_from_abi, cell_if_abi, realm_argument, wrap};

            // SAFETY: The caller passes a live realm.
            let (vm, realm) = unsafe { realm_argument(realm) };
            let wrapper = CallContext::new(vm, realm).with_brand(|cx| match interface_name {
                $arms
                _ => unreachable!("C++ names no other Rust interfaces"),
            });
            wrapper.as_ptr().cast()
        "#}
    };
    Ok(rust! {r#"
        /// # Safety
        ///
        /// The pointers must be a live realm and the live cell of an object of the interface.
        pub(crate) unsafe fn wrap_rust_interface_object(
            realm: *mut core::ffi::c_void,
            interface_name: u16,
            cell: *mut core::ffi::c_void,
        ) -> *mut core::ffi::c_void {
            $body
        }
    "#})
}

pub fn wrapper_in_realm(mapper: &TypeMapper<'_, '_>) -> Result<Source, String> {
    let model = mapper.model;
    let mut interfaces = model
        .interfaces
        .values()
        .filter(|interface| interface.implemented_in_rust() && interface.kind == InterfaceKind::Interface)
        .collect::<Vec<_>>();
    interfaces.sort_unstable_by_key(|interface| interface.name);
    let mut shared = Source::default();
    let mut private = Source::default();
    for interface in interfaces {
        let path = implementation(interface);
        if interface.extended_attributes.contains("NotSharedAcrossWorlds") {
            private.append(&rust! {r#"
                if is_exact_wrapper::<$path>(object) {
                    return true;
                }
            "#});
            continue;
        }
        if let Some(base) = model
            .inheritance_stack(interface)
            .iter()
            .find(|ancestor| ancestor.extended_attributes.contains("NotSharedAcrossWorlds"))
        {
            let origin = interface.definition;
            let location = origin.source.location(origin.declaration.span.start);
            return Err(format!(
                "{location}: {} inherits from [NotSharedAcrossWorlds] {} but is shared",
                interface.name, base.name
            ));
        }
        shared.append(&rust! {r#"
            if is_exact_wrapper::<$path>(object) {
                return Some(wrap(cx, implementation_of::<$path>(object)));
            }
        "#});
    }
    Ok(rust! {r#"
        pub(in crate::bindings) fn wrapper_of_rust_interface_object_in_realm(
            cx: &crate::bindings::world::BrandedCallContext<'_>,
            object: libjs_rust::api::Gc<libjs_rust::api::Object>,
        ) -> Option<libjs_rust::api::Gc<libjs_rust::api::Object>> {
            use crate::bindings::interface::{implementation_of, is_exact_wrapper, wrap};

            $shared
            None
        }

        pub(crate) fn is_wrapper_of_interface_not_shared_across_worlds(
            object: libjs_rust::api::Gc<libjs_rust::api::Object>,
        ) -> bool {
            use crate::bindings::interface::is_exact_wrapper;

            $private
            false
        }
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    fn module(text: &str) -> Module {
        Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: text.to_owned(),
        })
        .unwrap()
    }

    #[test]
    fn wrappers_keep_the_concrete_cell_and_external_parent_identity() {
        let modules = [
            module("interface EventTarget {};"),
            module("[ImplementedIn=Rust] interface Base : EventTarget {};"),
            module("[ImplementedIn=Rust] interface Derived : Base {};"),
        ];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let usage = DefinitionUsage::collect(&mapper).unwrap();
        let names = cpp_interface_names(&mapper, &usage).unwrap();
        assert!(names.as_str().contains("const EVENT_TARGET: u16 = 1;"));
        let source = wrap_for_cpp(&mapper, &usage).unwrap().into_string();
        assert!(source.contains("cell_if_abi::<crate::example::fixture::Base>"));
        assert!(source.contains("cell_if_abi::<crate::example::fixture::Derived>"));
        assert!(source.contains("cell_from_abi::<crate::example::fixture::Derived>"));
    }

    #[test]
    fn derived_interfaces_cannot_reenable_sharing() {
        let modules = [module(
            "
            [ImplementedIn=Rust, NotSharedAcrossWorlds] interface Secret {};
            [ImplementedIn=Rust] interface Leaked : Secret {};
        ",
        )];
        let model = Model::resolve(&modules).unwrap();
        let error = wrapper_in_realm(&TypeMapper::new(&model)).unwrap_err();
        assert!(error.contains("Leaked inherits from [NotSharedAcrossWorlds] Secret"));
    }
}
