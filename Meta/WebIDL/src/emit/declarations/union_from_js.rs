/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::polymorphic::{has_wrapper_conversion, variant_cases};
use crate::emit::argument::{Conversion, async_sequence_converter, conversion, converted_value, converter};
use crate::emit::{Arguments, Expr, Ident, Path, Source, rust};
use crate::names::{definition_path, implementation_path, module_name};
use crate::syntax::Type;
use crate::types::{RustType, TypeMapper, UnionMembers, UseSite};

fn buffer_rules(ty: Option<&Type>) -> Expr {
    let Some(ty) = ty else {
        return Expr::new("None");
    };
    let shared = ty.extended_attributes.contains("AllowShared");
    let resizable = ty.extended_attributes.contains("AllowResizable");
    Expr::new(format!(
        "Some(&BufferSourceRules {{ allow_shared: {shared}, allow_resizable: {resizable} }})"
    ))
}

fn buffer_variants(members: &UnionMembers) -> Source {
    if members.buffer_source.is_some() {
        return rust!("Self::BufferSource(buffer_source)");
    }
    let mut arms = Source::default();
    if members.array_buffer.is_some() {
        if members.shared_array_buffer.is_some() {
            arms.append(&rust! {r#"
                BufferSource::ArrayBuffer(buffer) if !buffer.is_shared_array_buffer() => Self::ArrayBuffer(buffer),
            "#});
        } else {
            arms.append(&rust!(
                "BufferSource::ArrayBuffer(buffer) => Self::ArrayBuffer(buffer),"
            ));
        }
    }
    if members.shared_array_buffer.is_some() {
        arms.append(&rust!(
            "BufferSource::ArrayBuffer(buffer) => Self::SharedArrayBuffer(buffer),"
        ));
    }
    if members.array_buffer_view.is_some() {
        arms.append(&rust! {r#"
            BufferSource::DataView(view) => Self::ArrayBufferView(ArrayBufferView::DataView(view)),
            BufferSource::TypedArray(view) => Self::ArrayBufferView(ArrayBufferView::TypedArray(view)),
        "#});
    }
    if members.array_buffer_view.is_none() || (members.array_buffer.is_none() && members.shared_array_buffer.is_none())
    {
        arms.append(&rust! {r#"
            _ => unreachable!("buffer_source_if only returns included buffer types"),
        "#});
    }
    rust! {r#"
        match buffer_source {
            $arms
        }
    "#}
}

fn member_conversion(mapper: &TypeMapper<'_, '_>, ty: &Type) -> Result<Conversion, String> {
    conversion(mapper, ty, &ty.extended_attributes, "value", &Ident::new("v"))
}

// https://webidl.spec.whatwg.org/#js-to-union
pub fn union_from_js(mapper: &TypeMapper<'_, '_>, ty: &Type, distinguishes_overloads: bool) -> Result<Source, String> {
    let RustType::Definition { path, borrows_vm } = mapper.rust_type(ty, UseSite::Conversion)? else {
        return Err("expected a union with its own enum".to_owned());
    };
    let path = Path::new(path);
    let model = mapper.model;

    let types = mapper.classify_union(ty)?;
    let mut steps = Source::default();
    if types.undefined {
        steps.append(&rust! {r#"
            // 1. If the union type includes undefined and V is undefined, then return the unique undefined value.
            if v.is_undefined() {
                return Ok(Self::Undefined);
            }
        "#});
    }
    if types.nullable {
        steps.append(&rust! {r#"
            // 2. If the union type includes a nullable type and V is null or undefined, then return the IDL value null.
            if v.is_nullish() {
                return Ok(Self::Null);
            }
        "#});
    }

    // 3. Let types be the flattened member types of the union type.
    let mut objects = Source::default();
    let dictionary = if let Some(ty) = &types.dictionary {
        let variant = Ident::new(mapper.union_variant(ty)?);
        let Conversion { function, arguments } = member_conversion(mapper, ty)?;
        let result = rust!("return Ok(Self::$variant($function$arguments?));");
        steps.append(&rust! {r#"
            // 4. If V is null or undefined, then:
            if v.is_nullish() {
                //     1. If types includes a dictionary type, then return the result of converting V to that dictionary type.
                $result
            }
        "#});
        Some(result)
    } else {
        None
    };

    if !types.interfaces.is_empty() {
        objects.append(&rust! {r#"
            // 5. If V is a platform object, then:
            //     1. If types includes an interface type that V implements, then return the IDL value that is a reference to the object V.
        "#});
    }
    let mut cases = Source::default();
    for name in &types.interfaces {
        let variant = Ident::new(name);
        let interface = &model.interfaces[name.as_str()];
        let file = &interface.definition.source.path;
        if types.interfaces.len() == 1 && !model.descendants.contains_key(name.as_str()) {
            objects.append(&rust! {r#"
                if let Some(object) = interface::implementation_if_wrapper(v.as_object()) {
                    return Ok(Self::$variant(object));
                }
            "#});
        } else if !model.descendants.contains_key(name.as_str()) {
            let id = Ident::new(module_name(name).to_ascii_uppercase());
            cases.append(&rust!(
                "Some(ids::$id) => return Ok(Self::$variant(implementation_of(wrapper))),"
            ));
        } else if crate::types::borrows_base(name) || has_wrapper_conversion(model, name) {
            let base = Path::new(implementation_path(name, file));
            objects.append(&rust! {r#"
                if interface::is_wrapper_of::<$base>(&v.as_object()) {
                    return Ok(Self::$variant(FromJs::from_js(vm, v)?));
                }
            "#});
        } else {
            let family = Path::new(definition_path(&format!("Any{name}"), file));
            cases.append(&variant_cases(model, name, Some(&family)));
        }
    }
    if !cases.is_empty() {
        objects.append(&rust! {r#"
            let wrapper = v.as_object();
            match wrapper_id(&wrapper) {
                $cases
                _ => {}
            }
        "#});
    }

    //     2. If types includes object, then return the IDL value that is a reference to the object V.
    // NB: Object-only alternatives in steps 5–10 share the return in step 11.7.
    let array_buffer = types.array_buffer.as_ref().or(types.buffer_source.as_ref());
    let shared_buffer = types.shared_array_buffer.as_ref();
    let view = types.array_buffer_view.as_ref().or(types.buffer_source.as_ref());
    if types
        .array_buffer
        .as_ref()
        .is_some_and(|ty| ty.extended_attributes.contains("AllowShared"))
    {
        return Err(format!("{path}: unsupported [AllowShared] ArrayBuffer"));
    }
    if array_buffer.is_some() {
        objects.append(&rust! {r#"
            // 6. If V is an Object, V has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is false, then:
            //     1. If types includes ArrayBuffer, then return the result of converting V to ArrayBuffer.
        "#});
    }
    //     2. If types includes object, then return the IDL value that is a reference to the object V.
    if shared_buffer.is_some() {
        objects.append(&rust! {r#"
            // 7. If V is an Object, V, has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is true, then:
            //     1. If types includes SharedArrayBuffer, then return the result of converting V to SharedArrayBuffer.
        "#});
    }
    //     2. If types includes object, then return the IDL value that is a reference to the object V.
    if view.is_some() || types.data_view.is_some() {
        objects.append(&rust! {r#"
            // 8. If V is an Object and V has a [[DataView]] internal slot, then:
            //     1. If types includes DataView, then return the result of converting V to DataView.
        "#});
    }
    //     2. If types includes object, then return the IDL value that is a reference to the object V.
    if let Some(ty) = &types.data_view {
        let Conversion { function, arguments } = member_conversion(mapper, ty)?;
        objects.append(&rust! {r#"
            if v.as_object().is::<libjs_rust::api::DataView>() {
                return Ok(Self::DataView($function$arguments?));
            }
        "#});
    }
    if view.is_some() || !types.typed_arrays.is_empty() {
        objects.append(&rust! {r#"
            // 9. If V is an Object and V has a [[TypedArrayName]] internal slot, then:
            //     1. If types includes a typed array type whose name is the value of V’s [[TypedArrayName]] internal slot, then return the result of converting V to that type.
        "#});
    }
    //     2. If types includes object, then return the IDL value that is a reference to the object V.
    if array_buffer.is_some() || shared_buffer.is_some() || view.is_some() {
        let array_buffer = buffer_rules(array_buffer);
        let shared_buffer = buffer_rules(shared_buffer);
        let view = buffer_rules(view);
        let result = buffer_variants(&types);
        objects.append(&rust! {r#"
            let buffer_types = BufferSourceTypes {
                array_buffer_type: $array_buffer,
                shared_array_buffer_type: $shared_buffer,
                array_buffer_view_type: $view,
            };
            if let Some(buffer_source) = conversions::buffer_source_if(vm, v.as_object(), buffer_types)? {
                return Ok(
                    $result
                );
            }
        "#});
    }
    for ty in &types.typed_arrays {
        let name = Ident::new(mapper.union_variant(ty)?);
        let Conversion { function, arguments } = member_conversion(mapper, ty)?;
        objects.append(&rust! {r#"
            let typed_array = v.as_object().downcast::<TypedArrayBase>();
            if typed_array.is_some_and(|array| array.kind() == TypedArrayKind::$name) {
                return Ok(Self::$name($function$arguments?));
            }
        "#});
    }
    if let Some(ty) = &types.callback_function {
        let variant = Ident::new(mapper.union_variant(ty)?);
        let Conversion { function, arguments } = member_conversion(mapper, ty)?;
        objects.append(&rust! {r#"
            // 10. If IsCallable(V) is true, then:
            if v.as_object().is_function() {
                //     1. If types includes a callback function type, then return the result of converting V to that callback function type.
                return Ok(Self::$variant($function$arguments?));
            }
        "#});
    }
    //     2. If types includes object, then return the IDL value that is a reference to the object V.
    let iterable = types.async_sequence_element.is_some()
        || types.sequence_element.is_some()
        || types.frozen_array_element.is_some();
    if iterable || dictionary.is_some() || types.record.is_some() || types.callback_interface.is_some() || types.object
    {
        objects.append(&rust! {r#"
            // 11. If V is an Object, then:
        "#});
    }
    let get_method = if types.async_sequence_element.is_some() {
        Expr::new("crate::bindings::async_sequence::Method::lookup(vm, v)?")
    } else {
        Expr::new("conversions::iterator_method(vm, v)?")
    };
    let get_method = if distinguishes_overloads {
        rust! {r#"
            let method = match method {
                Some(method) => method,
                None => $get_method,
            };
        "#}
    } else {
        rust!("let method = $get_method;")
    };
    if let Some(element) = &types.async_sequence_element {
        let convert = async_sequence_converter(mapper, element, "value")?;
        objects.append(&rust! {r#"
            //     1. If types includes an async sequence type, then
            //         1. If types does not include a string type or V does not have a [[StringData]] internal slot, then
        "#});
        let lookup = rust! {r#"
            //             1. Let asyncMethod be ? GetMethod(V, %Symbol.asyncIterator%).
            //             2. If asyncMethod is not undefined, return an IDL async sequence value with object set to V, method set to asyncMethod, and type set to "async".
            //             3. Let syncMethod be ? GetMethod(V, %Symbol.iterator%).
            //             4. If syncMethod is not undefined, return an IDL async sequence value with object set to V, method set to syncMethod, and type set to "sync".
            $get_method
            if let Some(method) = method {
                return Ok(Self::AsyncSequence(crate::bindings::async_sequence::AsyncSequence::from_method(v, method, $convert)));
            }
        "#};
        if types.string.is_some() {
            objects.append(&rust! {r#"
                if !v.as_object().is::<libjs_rust::api::StringObject>() {
                    $lookup
                }
            "#});
        } else {
            objects.append(&lookup);
        }
    }
    if let Some(element) = &types.sequence_element {
        let storage = if mapper.holds_cells(element) {
            Expr::new("MarkedVec::new(vm)")
        } else {
            Expr::new("Vec::new()")
        };
        let convert = converter(mapper, element, "value", "value", true, false)?;
        let arguments = Arguments::new([Expr::new("vm"), Expr::new("v"), Expr::new("method"), storage, convert]);
        objects.append(&rust! {r#"
            //     2. If types includes a sequence type, then
            //         1. Let method be ? GetMethod(V, %Symbol.iterator%).
            $get_method
            //         2. If method is not undefined, return the result of creating a sequence of that type from V and method.
            if let Some(method) = method {
                let sequence = conversions::sequence_from_iterable$arguments?;
                return Ok(Self::Sequence(sequence));
            }
        "#});
    }
    if let Some(element) = &types.frozen_array_element {
        let storage = if mapper.holds_cells(element) {
            Expr::new("MarkedVec::new(vm)")
        } else {
            Expr::new("Vec::new()")
        };
        let convert = converter(mapper, element, "value", "value", true, false)?;
        let arguments = Arguments::new([Expr::new("vm"), Expr::new("v"), Expr::new("method"), storage, convert]);
        objects.append(&rust! {r#"
            //     3. If types includes a frozen array type, then
            //         1. Let method be ? GetMethod(V, %Symbol.iterator%).
            $get_method
            //         2. If method is not undefined, return the result of creating a frozen array of that type from V and method.
            if let Some(method) = method {
                let array = conversions::frozen_array_from_iterable$arguments?;
                return Ok(Self::FrozenArray(array));
            }
        "#});
    }
    if let Some(result) = dictionary {
        objects.append(&rust! {r#"
            //     4. If types includes a dictionary type, then return the result of converting V to that dictionary type.
            $result
        "#});
    } else if let Some(ty) = &types.record {
        let record = converted_value(mapper, ty, &ty.extended_attributes, "value", "v", false)?;
        objects.append(&rust! {r#"
            //     5. If types includes a record type, then return the result of converting V to that record type.
            return Ok(Self::Record($record?));
        "#});
    } else if let Some(ty) = &types.callback_interface {
        let variant = Ident::new(mapper.union_variant(ty)?);
        let Conversion { function, arguments } = member_conversion(mapper, ty)?;
        objects.append(&rust! {r#"
            //     6. If types includes a callback interface type, then return the result of converting V to that callback interface type.
            return Ok(Self::$variant($function$arguments?));
        "#});
    } else if types.object {
        objects.append(&rust! {r#"
            //     7. If types includes object, then return the IDL value that is a reference to the object V.
            return Ok(Self::Object(crate::bindings::world::StoredValue::from(v)));
        "#});
    }
    if !objects.is_empty() {
        steps.append(&rust! {r#"
            if v.is_object() {
                $objects
            }
        "#});
    }

    if types.boolean {
        steps.append(&rust! {r#"
            // 12. If V is a Boolean, then:
            if v.is_boolean() {
                //     1. If types includes boolean, then return the result of converting V to boolean.
                return Ok(Self::Boolean(v.as_bool()));
            }
        "#});
    }
    let numeric = if let Some(ty) = &types.numeric {
        let variant = Ident::new(mapper.union_variant(ty)?);
        let Conversion {
            function,
            mut arguments,
        } = member_conversion(mapper, ty)?;
        if types.requires_identifier() {
            arguments = Arguments::new([Expr::new("vm"), Expr::new("v"), Expr::new("identifier")]);
        }
        // NB: With no intervening alternative, step 17 performs the same conversion.
        if types.string.is_some() || types.enumeration.is_some() || types.bigint {
            steps.append(&rust! {r#"
                // 13. If V is a Number, then:
                if v.is_number() {
                    //     1. If types includes a numeric type, then return the result of converting V to that numeric type.
                    return Ok(Self::$variant($function$arguments?));
                }
            "#});
        }
        Some(rust!("Ok(Self::$variant($function$arguments?))"))
    } else {
        None
    };
    if types.bigint {
        steps.append(&rust! {r#"
            // 14. If V is a BigInt, then:
            if v.is_bigint() {
                //     1. If types includes bigint, then return the result of converting V to bigint
                return Ok(Self::BigInt(v.as_bigint()));
            }
        "#});
    }
    if let Some(ty) = types.string.as_ref().or(types.enumeration.as_ref()) {
        let variant = Ident::new(mapper.union_variant(ty)?);
        let Conversion { function, arguments } = member_conversion(mapper, ty)?;
        steps.append(&rust! {r#"
            // 15. If types includes a string type, then return the result of converting V to that type.
            Ok(Self::$variant($function$arguments?))
        "#});
    } else if let Some(result) = &numeric
        && types.bigint
    {
        let conversion = bigint_or_numeric(result);
        steps.append(&rust! {r#"
            // 16. If types includes a numeric type and bigint, then return the result of converting V to either that numeric type or bigint.
            $conversion
        "#});
    } else if let Some(result) = numeric {
        steps.append(&rust! {r#"
            // 17. If types includes a numeric type, then return the result of converting V to that numeric type.
            $result
        "#});
    } else if types.boolean {
        steps.append(&rust! {r#"
            // 18. If types includes boolean, then return the result of converting V to boolean.
            Ok(Self::Boolean(v.to_boolean()))
        "#});
    } else if types.bigint {
        steps.append(&rust! {r#"
            // 19. If types includes bigint, then return the result of converting V to bigint.
            Ok(Self::BigInt(conversions::FromJs::from_js(vm, v)?))
        "#});
    } else {
        steps.append(&rust! {r#"
            // 20. Throw a TypeError.
            conversions::throw_no_union_types_matched(vm)
        "#});
    }

    let implementation = if borrows_vm {
        Expr::new(format!("impl<'vm> {path}<'vm>"))
    } else {
        Expr::new(format!("impl {path}"))
    };
    let vm = Expr::new(if borrows_vm { "vm: &'vm Vm" } else { "vm: &Vm" });
    let mut output = Source::default();
    let mut link = rust!("// https://webidl.spec.whatwg.org/#js-to-union");
    if iterable && distinguishes_overloads {
        let method = if types.async_sequence_element.is_some() {
            "crate::bindings::async_sequence::Method"
        } else {
            "libjs_rust::api::Gc<libjs_rust::api::FunctionObject>"
        };
        let mut parameters = vec![
            vm.clone(),
            Expr::new("v: Value"),
            Expr::new(format!("method: Option<Option<{method}>>")),
        ];
        let mut arguments = vec![Expr::new("vm"), Expr::new("v"), Expr::new("None")];
        if types.requires_identifier() {
            parameters.push(Expr::new("identifier: &str"));
            arguments.push(Expr::new("identifier"));
        }
        let parameters = Arguments::new(parameters);
        output.append(&rust! {r#"
            $implementation {
                $link
                pub(crate) fn from_js_with_method$parameters -> ThrowCompletionOr<Self> {
                    $steps
                }
            }
        "#});
        let arguments = Arguments::new(arguments);
        steps = rust!("Self::from_js_with_method$arguments");
        link = Source::default();
    }
    if types.requires_identifier() {
        output.append(&rust! {r#"
            $implementation {
                $link
                pub(crate) fn from_js_with_identifier($vm, v: Value, identifier: &str) -> ThrowCompletionOr<Self> {
                    $steps
                }
            }
        "#});
    } else if borrows_vm {
        output.append(&rust! {r#"
            $implementation {
                $link
                pub(crate) fn from_js($vm, v: Value) -> ThrowCompletionOr<Self> {
                    $steps
                }
            }
        "#});
    } else {
        let includes_undefined = if types.undefined {
            rust!("const INCLUDES_UNDEFINED: bool = true;")
        } else {
            Source::default()
        };
        output.append(&rust! {r#"
            impl conversions::FromJs for $path {
                $includes_undefined
                $link
                fn from_js(vm: &Vm, v: Value) -> ThrowCompletionOr<Self> {
                    $steps
                }
            }
        "#});
    }
    Ok(output)
}

// https://webidl.spec.whatwg.org/#js-to-bigint-or-numeric
fn bigint_or_numeric(numeric: &Source) -> Source {
    rust! {r#"
        // https://webidl.spec.whatwg.org/#js-to-bigint-or-numeric
        // 1. Let x be ? ToNumeric(V).
        let x = v.to_numeric(vm)?;

        // 2. If x is a BigInt, then
        if x.is_bigint() {
            //     1. Return the IDL bigint value that represents the same numeric value as x.
            return Ok(Self::BigInt(x.as_bigint()));
        }

        // 3. Assert: x is a Number.
        debug_assert!(x.is_number());

        // 4. Return the result of converting x to T.
        let v = x;
        $numeric
    "#}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};
    use crate::syntax::DeclarationKind;

    fn emit(text: &str) -> String {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: text.to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let DeclarationKind::Typedef(ty) = &model.definitions["Choice"].declaration.kind else {
            panic!()
        };
        union_from_js(&TypeMapper::new(&model), ty, true).unwrap().into_string()
    }

    #[test]
    fn nullish_values_precede_interface_and_iterable_tests() {
        let source = emit(
            r#"
            [ImplementedIn=Rust] interface Base {};
            [ImplementedIn=Rust] interface Child : Base {};
            dictionary Config {};
            typedef (Base or sequence<Child> or Config or DOMString) Choice;
        "#,
        );
        let nullish = source.find("if v.is_nullish()").unwrap();
        let base = source.find("match wrapper_id(&wrapper)").unwrap();
        assert_eq!(source.matches("wrapper_id(&wrapper)").count(), 1);
        assert!(source.contains("Some(ids::BASE) => return Ok(Self::Base(crate::example::fixture::AnyBase::Base("));
        assert!(source.contains("Some(ids::CHILD) => return Ok(Self::Base(crate::example::fixture::AnyBase::Child("));
        let iterator = source.find("conversions::iterator_method(vm, v)").unwrap();
        let fallback = source.rfind("Self::Config(").unwrap();
        let string = source.find("Self::DOMString(").unwrap();
        assert!(nullish < base && base < iterator && iterator < fallback && fallback < string);
        assert!(source.contains("fn from_js(vm: &'vm Vm, v: Value)"));
        assert!(source.contains("MarkedVec::new(vm)"));
        assert_eq!(source.matches("iterator_method").count(), 1);
    }

    #[test]
    fn one_class_check_selects_the_member_and_its_concrete_type() {
        let source = emit(
            r#"
                [ImplementedIn=Rust] interface Base {};
                [ImplementedIn=Rust] interface Child : Base {};
                [ImplementedIn=Rust] interface Other {};
                typedef (Base or Other or DOMString) Choice;
            "#,
        );
        assert_eq!(source.matches("wrapper_id(&wrapper)").count(), 1);
        assert!(source.contains("Some(ids::OTHER) => return Ok(Self::Other(implementation_of(wrapper)))"));
        assert!(source.contains("Some(ids::CHILD) => return Ok(Self::Base(crate::example::fixture::AnyBase::Child("));
        assert!(!source.contains("::of_wrapper("));

        let source = emit("[ImplementedIn=Rust] interface Leaf {}; typedef (Leaf or DOMString) Choice;");
        assert!(source.contains("implementation_if_wrapper(v.as_object())"));
        assert!(!source.contains("wrapper_id("));
    }

    #[test]
    fn only_numbers_take_the_numeric_member_in_a_union_with_an_enumeration() {
        let source = emit(
            r#"
            enum Auto { "auto" };
            typedef (double or Auto) Choice;
        "#,
        );
        assert!(source.contains("fn from_js_with_identifier(vm: &Vm, v: Value, identifier: &str)"));
        assert_eq!(source.matches("conversions::to_double(vm, v, identifier)").count(), 1);
        let numeric = source.find("if v.is_number()").unwrap();
        let step = source.find("// 15.").unwrap();
        let enumeration = source.find("Self::Auto(").unwrap();
        assert!(numeric < step && step < enumeration);
        assert!(source.contains("Auto as conversions::FromJs>::from_js(vm, v)?"));
        assert!(!source.contains("v.is_string()"));
    }

    #[test]
    fn undefined_takes_precedence_over_a_nullable_member() {
        let source = emit("typedef (DOMString? or boolean or undefined) Choice;");
        assert!(source.contains("const INCLUDES_UNDEFINED: bool = true;"));
        let undefined = source.find("return Ok(Self::Undefined)").unwrap();
        let null = source.find("return Ok(Self::Null)").unwrap();
        let boolean = source.find("if v.is_boolean()").unwrap();
        assert!(undefined < null && null < boolean);
    }

    #[test]
    fn numeric_fallback_needs_no_duplicate_number_conversion() {
        let source = emit("typedef (unsigned long or sequence<unsigned long>) Choice;");
        assert!(!source.contains("v.is_number()"));
        assert_eq!(source.matches("Self::UnsignedLong(").count(), 1);
        assert!(source.contains("// 17. If types includes a numeric type"));
    }

    #[test]
    fn numeric_fallback_coerces_once_and_dispatches_on_the_primitive() {
        let source = emit("typedef (byte or bigint) Choice;");
        assert!(source.contains("Self::Byte(conversions::to_byte(vm, v)?)"));
        let exact = source.find("if v.is_bigint()").unwrap();
        let fallback = source.find("let x = v.to_numeric(vm)?").unwrap();
        let bigint = source.find("Self::BigInt(x.as_bigint())").unwrap();
        let number = source.find("let v = x;").unwrap();
        assert!(exact < fallback && fallback < bigint && bigint < number);
        assert_eq!(source.matches("to_numeric").count(), 1);
        assert!(!emit("typedef (DOMString or long or bigint) Choice;").contains("to_numeric"));
        assert!(emit("typedef (bigint or DataView) Choice;").contains("Self::BigInt(conversions::FromJs::from_js"));
    }

    #[test]
    fn integer_members_apply_their_own_range_annotation() {
        for name in [
            "byte",
            "octet",
            "short",
            "unsigned short",
            "long",
            "unsigned long",
            "long long",
            "unsigned long long",
        ] {
            for (attribute, suffix) in [("Clamp", "clamping"), ("EnforceRange", "enforcing_range")] {
                let source = emit(&format!("typedef ([{attribute}] {name} or bigint) Choice;"));
                let function = format!("conversions::to_{}_{suffix}(vm, v)", name.replace(' ', "_"));
                assert_eq!(source.matches(&function).count(), 2);
            }
        }
    }

    #[test]
    fn a_data_view_precedes_a_callback_interface() {
        let source =
            emit("callback interface Listener { undefined handle(); }; typedef (DataView or Listener) Choice;");
        let view = source.find("Self::DataView(conversions::to_data_view").unwrap();
        let listener = source.find("Self::Listener(").unwrap();
        assert!(view < listener);
        assert!(!source.contains("TypedArrayBase"));
    }

    #[test]
    fn async_sequences_prefer_iterables_but_leave_boxed_strings_alone() {
        let source = emit("typedef (async_sequence<long> or DOMString) Choice;");
        let guard = source
            .find("if !v.as_object().is::<libjs_rust::api::StringObject>()")
            .unwrap();
        let lookup = source.find("Method::lookup(vm, v)").unwrap();
        let sequence = source.find("Self::AsyncSequence(").unwrap();
        let string = source.find("Self::DOMString(").unwrap();
        assert!(guard < lookup && lookup < sequence && sequence < string);
        assert!(source.contains("AsyncSequence::from_method(v, method,"));
        assert!(!emit("typedef (async_sequence<long> or boolean) Choice;").contains("StringObject"));
    }

    #[test]
    fn iterable_members_reuse_both_successful_and_missing_overload_lookups() {
        for (member, lookup, conversion) in [
            ("sequence<long>", "iterator_method(vm, v)", "sequence_from_iterable"),
            (
                "FrozenArray<long>",
                "iterator_method(vm, v)",
                "frozen_array_from_iterable",
            ),
            (
                "async_sequence<long>",
                "Method::lookup(vm, v)",
                "AsyncSequence::from_method",
            ),
        ] {
            let source = emit(&format!("typedef ({member} or DOMString) Choice;"));
            assert!(source.contains("fn from_js_with_method("));
            assert!(source.contains("Some(method) => method,"));
            assert!(source.contains("Self::from_js_with_method(vm, v, None)"));
            assert_eq!(source.matches(lookup).count(), 1);
            assert!(source.contains(conversion));
        }
    }

    #[test]
    fn buffer_rules_follow_the_annotated_member() {
        let source = emit(
            r#"
            typedef (DataView or Uint32Array) ArrayBufferView;
            typedef (ArrayBuffer or SharedArrayBuffer or [AllowShared] ArrayBufferView) Choice;
        "#,
        );
        assert!(source.contains("array_buffer_type: Some(&BufferSourceRules { allow_shared: false"));
        assert!(source.contains("array_buffer_view_type: Some(&BufferSourceRules { allow_shared: true"));
        assert!(source.contains("if !buffer.is_shared_array_buffer() => Self::ArrayBuffer(buffer)"));
        assert!(source.contains("=> Self::SharedArrayBuffer(buffer)"));
    }
}
