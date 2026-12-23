/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::NativeDefinition;
use crate::emit::argument::{Conversion, conversion};
use crate::emit::{Ident, Type, rust};
use crate::syntax::Type as IdlType;
use crate::types::{TypeMapper, UseSite};

pub(super) fn callback(mapper: &TypeMapper<'_, '_>, name: &str, ty: &IdlType) -> Result<NativeDefinition, String> {
    let native = Type::new(mapper.rust_type(ty, UseSite::Conversion)?.declaration_type());
    let Conversion { function, arguments } =
        conversion(mapper, ty, &ty.extended_attributes, name, &Ident::new("value"))?;
    let name = Ident::new(name);
    let source = rust!("pub(crate) type $name = $native;");
    let check = rust! {r#"
        fn check(vm: &Vm, value: Value) -> ThrowCompletionOr<$name> {
            $function$arguments
        }
    "#};
    Ok(NativeDefinition { source, check })
}

#[cfg(test)]
mod tests {
    use crate::emit::declarations::{assert_native_types, declaration};
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};
    use crate::types::TypeMapper;

    #[test]
    fn callback_results_use_the_native_type_when_it_can_leave_the_callback_realm() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Sink.idl".to_owned(),
            text: r#"
                enum Kind { "leaf" };
                dictionary Options { Kind kind; };
                dictionary Rooted { sequence<object> objects; };
                [ImplementedIn=Rust] interface Item {};
                callback GetOptions = Options? ();
                callback GetItem = Item ();
                callback GetKinds = sequence<Kind> ();
                callback interface GetKind { Kind pick(); };
                callback GetObjects = sequence<Item> ();
                callback GetRooted = Rooted ();
                [ImplementedIn=Rust] interface Sink {
                    undefined consume(GetOptions options, GetItem item, GetKinds kinds, GetKind kind, GetObjects objects, GetRooted rooted);
                };
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let checks = assert_native_types(&mapper).unwrap().into_string();
        assert!(checks.contains("TypedCallbackFunction<Option<crate::example::sink::Options>>"));
        assert!(checks.contains("TypedCallbackFunction<crate::bindings::interface::Ref<crate::example::sink::Item>>"));
        assert!(checks.contains("TypedCallbackFunction<Vec<crate::example::sink::Kind>>"));
        assert!(checks.contains("TypedCallbackInterface<crate::example::sink::Kind>"));
        assert!(checks.contains("\"pick\""));
        assert!(checks.contains("type GetObjects = crate::bindings::callback::CallbackFunction;"));
        assert!(checks.contains("type GetRooted = crate::bindings::callback::CallbackFunction;"));
    }

    #[test]
    fn callback_aliases_preserve_result_conversion_and_operation_names() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Sink.idl".to_owned(),
            text: r#"
                callback Format = DOMString? ();
                callback interface Filter { boolean test(); };
                callback Load = Promise<any> ();
                [ImplementedIn=Rust] interface Sink {
                    undefined consume(Format? format, Filter filter, Load load);
                };
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let format = declaration(&model, &mapper, "Format").unwrap();
        assert!(
            format
                .as_str()
                .contains("TypedCallbackFunction<Option<ak::Utf16String>>")
        );
        let checks = assert_native_types(&mapper).unwrap();
        assert!(checks.as_str().contains("TypedCallbackInterface<bool>"));
        assert!(checks.as_str().contains("\"test\""));
        assert!(checks.as_str().contains("PromiseCallbackFunction::from_js"));
    }
}
