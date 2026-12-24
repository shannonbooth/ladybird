/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::CollectionBinding;
use crate::emit::argument::{conversion, default_value};
use crate::emit::{Arguments, Expr, Ident, Literal, Source, rust};
use crate::names::{local_name, module_name};
use crate::syntax::Argument;
use crate::types::{TypeMapper, UseSite};

pub struct AsyncIterator {
    pub pair: bool,
    pub defines_return: bool,
    pub conversions: Source,
    pub idl_args: Vec<Expr>,
}

// https://webidl.spec.whatwg.org/#converting-arguments-for-an-asynchronous-iterator-method
pub fn convert_arguments_for_an_asynchronous_iterator_method(
    mapper: &TypeMapper<'_, '_>,
    parameters: &[Argument],
) -> Result<(Source, Vec<Expr>), String> {
    // 1. Let idlArgs be an empty list.
    let mut idl_args = Vec::new();
    let mut conversions = Source::default();

    // 2. Let argCount be the number of arguments of definition’s asynchronously iterable declaration, or 0 if the
    //    asynchronously iterable declaration does not have an argument list.
    let arg_count = parameters.len();

    // 3. Let i be 0.
    let mut i = 0;

    // 4. While i < argCount:
    while i < arg_count {
        let parameter = &parameters[i];
        let idl_type = mapper.model.resolve_type(&parameter.idl_type);
        let local = Ident::new(local_name(&parameter.name));

        //     1. If i ≥ args’s size, or if args[i] is undefined, then:
        //         1. If the argument to the asynchronously iterable declaration at index i is declared with a default
        //            value, then append that default value to idlArgs.
        let missing = if let Some(literal) = parameter.default_value() {
            default_value(mapper, &idl_type, literal, UseSite::Conversion)?
        //         2. Otherwise, append to idlArgs the special value "missing".
        } else {
            Expr::new("None")
        };

        //     2. Otherwise, append to idlArgs the result of converting args[i] to the IDL type given in the
        //        asynchronously iterable declaration’s argument list at index i.
        let convert = conversion(
            mapper,
            &idl_type,
            &Default::default(),
            &Expr::string_literal(&parameter.name),
            &Ident::new("v"),
        )?;
        let present = match (idl_type.nullable, parameter.default_value().is_none()) {
            (false, false) => rust!("$convert?"),
            (false, true) => rust!("Some($convert?)"),
            (true, false) => rust!("if v.is_null() { None } else { Some($convert?) }"),
            (true, true) => rust!("Some(if v.is_null() { None } else { Some($convert?) })"),
        };
        rust! {conversions, r#"
            let v = vm.argument($i);
            let $local = if v.is_undefined() {
                $missing
            } else {
                $present
            };
        "#}
        idl_args.push(Expr::new(local.as_str()));

        //     3. Set i to i + 1.
        i += 1;
    }

    // 5. Return idlArgs.
    Ok((conversions, idl_args))
}

fn async_iterator_prototype(name: &str, declaration: &AsyncIterator) -> Source {
    let pair = declaration.pair;
    let class = Ident::new(format!(
        "{}_ASYNC_ITERATOR_HOST_CLASS",
        module_name(name).to_ascii_uppercase()
    ));
    let tag = Literal(&format!("{name} AsyncIterator"));
    let return_method = if declaration.defines_return {
        rust! {r#"
            interface::define_operation(
                vm,
                realm,
                prototype,
                "return",
                web_native!(async_iterable::async_iterator_return::<Implementation>),
                1,
            );
        "#}
    } else {
        Source::default()
    };
    rust! {r#"
        use crate::bindings::async_iterable::{
            self, AsyncIterationKind, DefaultAsyncIterator, DefaultAsyncIteratorClasses, create_default_async_iterator,
        };

        use libjs_rust::api::{EmbedderClass, JSHostClass};

        static ASYNC_ITERATOR_CELL_CLASS: EmbedderClass<DefaultAsyncIterator<Implementation>> =
            EmbedderClass::new($tag);

        impl DefaultAsyncIteratorClasses for Implementation {
            const HAS_PAIR_DECLARATION: bool = $pair;
            const ASYNC_ITERATOR_CELL_CLASS: &'static EmbedderClass<DefaultAsyncIterator<Self>> = &ASYNC_ITERATOR_CELL_CLASS;

            fn async_iterator_class() -> &'static JSHostClass {
                &super::wrapper_classes::$class
            }
        }

        pub(crate) fn initialize_async_iterator_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
            interface::define_to_string_tag(vm, prototype, $tag);
            interface::define_operation(
                vm,
                realm,
                prototype,
                "next",
                web_native!(async_iterable::async_iterator_next::<Implementation>),
                0,
            );
            $return_method
        }
    "#}
}

// https://webidl.spec.whatwg.org/#define-the-asynchronous-iteration-methods
pub fn define_the_asynchronous_iteration_methods(
    name: &str,
    declaration: Option<&AsyncIterator>,
    has_iteration_methods: bool,
    target: &Expr,
) -> Result<CollectionBinding, String> {
    // 1. If definition does not have an asynchronously iterable declaration (of either sort), then return.
    let Some(declaration) = declaration else {
        return Ok(CollectionBinding::default());
    };

    // 2. Assert: definition does not have an indexed property getter or an iterable declaration.
    if has_iteration_methods {
        return Err(format!(
            "{name} has both synchronous and asynchronous iteration methods"
        ));
    }

    let mut natives = async_iterator_prototype(name, declaration);
    let conversions = &declaration.conversions;
    let arguments = Arguments::new(
        [Expr::new("&idl_object"), Expr::new("cx")]
            .into_iter()
            .chain(declaration.idl_args.iter().cloned()),
    );

    // 3. If definition has a pair asynchronously iterable declaration, then define the %Symbol.asyncIterator% and
    //    entries methods:
    if declaration.pair {
        //     1. Let steps be the following series of steps, given function argument values args:
        natives.newline();
        rust! {natives, r#"
            // https://webidl.spec.whatwg.org/#define-the-asynchronous-iteration-methods
            fn async_entries_function(vm: &Vm) -> ThrowCompletionOr<Value> {
                //         1. Let jsValue be ? ToObject(this value).
                //         2. If jsValue is a platform object, then perform a security check, passing jsValue,
                //            "%Symbol.asyncIterator%", and "method".
                //         3. If jsValue does not implement definition, then throw a TypeError.
                //         4. Let idlObject be the IDL interface type value that represents a reference to jsValue.
                let (idl_object, cx) = Implementation::this_implementation(vm, "%Symbol.asyncIterator%", SecurityCheckType::Method)?;

                //         5. Let idlArgs be the result of converting arguments for an asynchronous iterator method given args.
                $conversions

                //         6. Let iterator be a newly created default asynchronous iterator object for definition with
                //            idlObject as its target, "key+value" as its kind, and is finished set to false.
                //         7. Run the asynchronous iterator initialization steps for definition with idlObject, iterator, and
                //            idlArgs, if any such steps exist.
                let state = cx
                    .with_brand(|cx| Implementation::asynchronous_iterator_initialization_steps$arguments)
                    .or_throw(cx.vm())?;

                //         8. Return iterator.
                Ok(cx.with_brand(|cx| {
                    create_default_async_iterator::<Implementation>(cx, state, AsyncIterationKind::KeyValue)
                }))
            }
        "#}
        //     2. Let F be CreateBuiltinFunction(steps, 0, "entries", « », realm).
        //     3. Perform DefineMethodProperty(target, %Symbol.asyncIterator%, F, false).
        //     4. Perform ! CreateDataPropertyOrThrow(target, "entries", F).
    }

    // 4. If definition has a pair asynchronously iterable declaration, then define the keys method:
    if declaration.pair {
        //     1. Let steps be the following series of steps, given function argument values args:
        natives.newline();
        rust! {natives, r#"
            // https://webidl.spec.whatwg.org/#define-the-asynchronous-iteration-methods
            fn async_keys_function(vm: &Vm) -> ThrowCompletionOr<Value> {
                //         1. Let jsValue be ? ToObject(this value).
                //         2. If jsValue is a platform object, then perform a security check, passing jsValue, "keys", and
                //            "method".
                //         3. If jsValue does not implement definition, then throw a TypeError.
                //         4. Let idlObject be the IDL interface type value that represents a reference to jsValue.
                let (idl_object, cx) = Implementation::this_implementation(vm, "keys", SecurityCheckType::Method)?;

                //         5. Let idlArgs be the result of converting arguments for an asynchronous iterator method given args.
                $conversions

                //         6. Let iterator be a newly created default asynchronous iterator object for definition with
                //            idlObject as its target, "key" as its kind, and is finished set to false.
                //         7. Run the asynchronous iterator initialization steps for definition with idlObject, iterator, and
                //            idlArgs, if any such steps exist.
                let state = cx
                    .with_brand(|cx| Implementation::asynchronous_iterator_initialization_steps$arguments)
                    .or_throw(cx.vm())?;

                //         8. Return iterator.
                Ok(cx.with_brand(|cx| {
                    create_default_async_iterator::<Implementation>(cx, state, AsyncIterationKind::Key)
                }))
            }
        "#}
        //     2. Let F be CreateBuiltinFunction(steps, 0, "keys, « », realm).
        //     3. Perform ! CreateDataPropertyOrThrow(target, "keys", F).
    }

    // 5. Define the values, and possibly %Symbol.asyncIterator%, methods:
    //     1. Let steps be the following series of steps, given function argument values args:
    natives.newline();
    rust! {natives, r#"
        // https://webidl.spec.whatwg.org/#define-the-asynchronous-iteration-methods
        fn async_values_function(vm: &Vm) -> ThrowCompletionOr<Value> {
            //         1. Let jsValue be ? ToObject(this value).
            //         2. If jsValue is a platform object, then perform a security check, passing jsValue, "values", and
            //            "method".
            //         3. If jsValue does not implement definition, then throw a TypeError.
            //         4. Let idlObject be the IDL interface type value that represents a reference to jsValue.
            let (idl_object, cx) = Implementation::this_implementation(vm, "values", SecurityCheckType::Method)?;

            //         5. Let idlArgs be the result of converting arguments for an asynchronous iterator method given args.
            $conversions

            //         6. Let iterator be a newly created default asynchronous iterator object for definition with idlObject as
            //            its target, "value" as its kind, and is finished set to false.
            //         7. Run the asynchronous iterator initialization steps for definition with idlObject, iterator, and
            //            idlArgs, if any such steps exist.
            let state = cx
                .with_brand(|cx| Implementation::asynchronous_iterator_initialization_steps$arguments)
                .or_throw(cx.vm())?;

            //         8. Return iterator.
            Ok(cx.with_brand(|cx| {
                create_default_async_iterator::<Implementation>(cx, state, AsyncIterationKind::Value)
            }))
        }
    "#}
    //     2. Let F be CreateBuiltinFunction(steps, 0, "values", « », realm).
    //     3. Perform ! CreateDataPropertyOrThrow(target, "values", F).
    //     4. If definition has a value asynchronously iterable declaration, then perform ! DefineMethodProperty(target,
    //        %Symbol.asyncIterator%, F, false).
    // NB: The runtime creates and installs the functions together.
    let methods = if !declaration.pair {
        rust! {r#"
            async_iterable::define_async_iterator_properties(
                vm,
                realm,
                $target,
                web_native!(async_values_function),
                0,
            );
        "#}
    } else {
        rust! {r#"
            async_iterable::define_pair_async_iterator_properties(
                vm,
                realm,
                $target,
                web_native!(async_entries_function),
                web_native!(async_keys_function),
                web_native!(async_values_function),
                0,
            );
        "#}
    };
    Ok(CollectionBinding {
        native: natives,
        registration: methods,
    })
}
