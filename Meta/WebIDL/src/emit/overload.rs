/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::argument::{ArgumentValue, argument, async_sequence_converter, converter, default_value};
use super::{Arguments, Expr, Ident, Literal, Source, rust};
use crate::names::{definition_path, local_name};
use crate::overloads::{
    Category, Optionality, category, compute_the_effective_overload_set, distinguishing_argument_index,
    includes_a_dictionary_type, includes_a_nullable_type, includes_undefined,
};
use crate::resolve::Model;
use crate::syntax::{Argument, Type, TypeKind};
use crate::types::TypeMapper;

fn member_types(ty: &Type) -> Vec<&Type> {
    match &ty.kind {
        TypeKind::Union(members) => members.iter().flat_map(member_types).collect(),
        _ => vec![ty],
    }
}

// https://webidl.spec.whatwg.org/#dfn-overload-resolution-algorithm
pub fn overload_resolution_algorithm(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    f: &[&[Argument]],
    name: &str,
    calls: &[Source],
) -> Result<Source, String> {
    use Category::*;

    if f.is_empty() || f.len() != calls.len() {
        return Err(format!("{name}: expected one call for each overload"));
    }
    // NB: One argument beyond the longest fixed signature leaves only variadic candidates.
    let first_variadic_only_arity = f
        .iter()
        .filter(|arguments| !arguments.last().is_some_and(|argument| argument.variadic))
        .map(|arguments| arguments.len() + 1)
        .max()
        .unwrap_or(0);
    let s = compute_the_effective_overload_set(f, first_variadic_only_arity);

    // 1. Let maxarg be the length of the longest type list of the entries in S.
    let maxarg = s.iter().map(|entry| entry.types.len()).max().unwrap();

    // 2. Let n be the size of args.
    let n = Expr::new("vm.argument_count()");

    // 3. Initialize argcount to be min(maxarg, n).
    // NB: Variadic arguments beyond maxarg have the same dispatch as maxarg and are converted in a loop.
    let count = Expr::new(format!("{n}.min({maxarg})"));
    let mut dispatch = Source::default();
    let mut unmatched = rust!("_ => unreachable!(),");
    // NB: With a single signature the argument converters already handle missing and variadic values.
    let first = if f.len() == 1 { maxarg } else { 0 };
    for argcount in first..=maxarg {
        // 4. Remove from S all entries whose type list is not of length argcount.
        let entries: Vec<_> = s.iter().filter(|entry| entry.types.len() == argcount).collect();

        // 5. If S is empty, then throw a TypeError.
        if f.len() == 1 {
            let name = Literal(name);
            let required = s.iter().map(|entry| entry.types.len()).min().unwrap();
            if required == 1 {
                dispatch.append(&rust! {r#"
                    if vm.argument_count() < 1 {
                        return vm.throw_completion(ErrorKind::TypeError, ErrorType::BadArgCountOne, &[&$name]);
                    }
                "#});
            } else if required > 1 {
                dispatch.append(&rust! {r#"
                    if vm.argument_count() < $required {
                        return vm.throw_completion(ErrorKind::TypeError, ErrorType::BadArgCountMany, &[&$name, &$required]);
                    }
                "#});
            }
        } else if entries.is_empty() {
            unmatched = rust! {r#"
                _ => {
                    vm.throw_completion(ErrorKind::TypeError, ErrorType::OverloadResolutionFailed, &[])
                }
            "#};
            continue;
        }

        // 6. Initialize d to −1.
        let mut d = None;

        // 7. Initialize method to undefined.
        let mut method = None;

        // 8. If there is more than one entry in S, then set d to be the distinguishing argument index for the entries
        //    of S.
        if entries.len() > 1 {
            d = distinguishing_argument_index(model, &s, argcount)?;
        }

        // 9. Initialize values to be an empty list, where each entry will be either an IDL value or the special value
        //    “missing”.
        let mut values = Source::default();

        // 10. Initialize i to 0.
        let mut i = 0;

        // 11. While i < d:
        while d.is_some_and(|d| i < d) {
            //     1. Let V be args[i].
            //     2. Let type be the type at index i in the type list of any entry in S.
            //     Note: All entries in S at this point have the same type and optionality value at index i.
            //     3. Let optionality be the value at index i in the list of optionality values of any entry in S.
            let parameter = &f[entries[0].callable][i];

            //     4. If optionality is “optional” and V is undefined, then:
            //         1. If the argument at index i is declared with a default value, then append to values that
            //            default value.
            //         2. Otherwise, append to values the special value “missing”.
            //     5. Otherwise, append to values the result of converting V to IDL type type.
            values.append(&argument(model, mapper, parameter, i, ArgumentValue::Read)?);

            //     6. Set i to i + 1.
            i += 1;
        }

        // 12. If i = d, then:
        if Some(i) == d {
            //     1. Let V be args[i].
            //     Note: This is the argument that will be used to resolve which overload is selected.
            values.append(&rust!("let v = vm.argument($i);"));
            let types: Vec<_> = entries.iter().map(|entry| model.resolve_type(entry.types[i])).collect();
            let candidates: Vec<_> = entries
                .iter()
                .zip(&types)
                .flat_map(|(entry, ty)| {
                    member_types(ty)
                        .into_iter()
                        .map(move |member| (entry.callable, member, category(model, member)))
                })
                .collect();
            let find = |test: fn(Category<'_>) -> bool| {
                candidates
                    .iter()
                    .find_map(|&(callable, _, category)| category.is_some_and(test).then_some(callable))
            };
            let mut tests = Source::default();
            let nullish = types
                .iter()
                .position(|ty| includes_a_nullable_type(ty) || includes_a_dictionary_type(model, ty))
                .map(|index| entries[index].callable);

            //     2. If V is undefined, and there is an entry in S whose list of optionality values has “optional” at
            //        index i, then remove from S all other entries.
            if let Some(entry) = entries
                .iter()
                .find(|entry| entry.optionality_values[i] == Optionality::Optional)
                && Some(entry.callable) != nullish
            {
                let callable = entry.callable;
                tests.append(&rust!("if v.is_undefined() { break 'resolve $callable; }"));
            }

            //     3. Otherwise: if V is null or undefined, and there is an entry in S that has one of the following types
            //        at position i of its type list, a nullable type a dictionary type an annotated type whose inner type
            //        is one of the above types a union type or annotated union type that includes a nullable type or that
            //        has a dictionary type in its flattened members then remove from S all other entries.
            if let Some(callable) = nullish {
                tests.append(&rust!("if v.is_nullish() { break 'resolve $callable; }"));
            }

            //     4. Otherwise: if V is a platform object, and there is an entry in S that has one of the following types
            //        at position i of its type list, an interface type that V implements object a nullable version of any
            //        of the above types an annotated type whose inner type is one of the above types a union type,
            //        nullable union type, or annotated union type that has one of the above types in its flattened member
            //        types then remove from S all other entries.
            // NB: An object argument cannot compete with another object category. Step 11 covers it.
            for &(callable, _, category) in &candidates {
                if let Some(InterfaceLike(name)) = category
                    && let Some(interface) = model.interfaces.get(name)
                {
                    let path = definition_path(name, &interface.definition.source.path);
                    let implements = Expr::new(format!(
                        "libjs_rust::api::is_host_instance_of(&v.as_object(), <{path} as crate::bindings::interface::Interface>::wrapper_class())"
                    ));
                    tests.append(&rust! {r#"
                        if v.is_object() && $implements {
                            break 'resolve $callable;
                        }
                    "#});
                }
            }

            //     5. Otherwise: if V is an Object, V has an [[ArrayBufferData]] internal slot, and there is an entry in S
            //        that has one of the following types at position i of its type list, ArrayBuffer SharedArrayBuffer
            //        object a nullable version of either of the above types an annotated type whose inner type is one of
            //        the above types a union type, nullable union type, or annotated union type that has one of the above
            //        types in its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| matches!(c, InterfaceLike("ArrayBuffer" | "SharedArrayBuffer"))) {
                tests.append(&rust! {r#"
                    if v.is_object() && v.as_object().downcast::<libjs_rust::api::ArrayBuffer>().is_some() {
                        break 'resolve $callable;
                    }
                "#});
            }

            //     6. Otherwise: if V is an Object, V has a [[DataView]] internal slot, and there is an entry in S that
            //        has one of the following types at position i of its type list, DataView object a nullable version of
            //        either of the above types an annotated type whose inner type is one of the above types a union type,
            //        nullable union type, or annotated union type that has one of the above types in its flattened member
            //        types then remove from S all other entries.
            if let Some(callable) = find(|c| matches!(c, InterfaceLike("DataView"))) {
                tests.append(&rust! {r#"
                    if v.is_object() && v.as_object().downcast::<libjs_rust::api::DataView>().is_some() {
                        break 'resolve $callable;
                    }
                "#});
            }

            //     7. Otherwise: if V is an Object, V has a [[TypedArrayName]] internal slot, and there is an entry in S
            //        that has one of the following types at position i of its type list, a typed array type whose name is
            //        equal to the value of V’s [[TypedArrayName]] internal slot object a nullable version of either of
            //        the above types an annotated type whose inner type is one of the above types a union type, nullable
            //        union type, or annotated union type that has one of the above types in its flattened member types
            //        then remove from S all other entries.
            if find(|c| c == Object).is_none() {
                let mut kinds = Source::default();
                let mut exhaustive = true;
                for &name in crate::syntax::TYPED_ARRAY_TYPES {
                    if let Some(&(callable, _, _)) = candidates
                        .iter()
                        .find(|(_, _, category)| *category == Some(InterfaceLike(name)))
                    {
                        let kind = Ident::new(name);
                        kinds.append(&rust!(
                            "libjs_rust::api::TypedArrayKind::$kind => break 'resolve $callable,"
                        ));
                    } else {
                        exhaustive = false;
                    }
                }
                if !kinds.is_empty() {
                    if !exhaustive {
                        kinds.append(&rust!("_ => {}"));
                    }
                    tests.append(&rust! {r#"
                        if v.is_object()
                            && let Some(array) = v.as_object().downcast::<libjs_rust::api::TypedArrayBase>()
                        {
                            match array.kind() {
                                $kinds
                            }
                        }
                    "#});
                }
            }

            //     8. Otherwise: if IsCallable(V) is true, and there is an entry in S that has one of the following types
            //        at position i of its type list, a callback function type object a nullable version of any of the
            //        above types an annotated type whose inner type is one of the above types a union type, nullable
            //        union type, or annotated union type that has one of the above types in its flattened member types
            //        then remove from S all other entries.
            if let Some(callable) = find(|c| matches!(c, CallbackFunction(_))) {
                tests.append(&rust!("if v.is_function() { break 'resolve $callable; }"));
            }

            //     9. Otherwise: if V is an Object and there is an entry in S that has one of the following types
            //        at position i of its type list, an async sequence type a nullable version of any of the above
            //        types an annotated type whose inner type is one of the above types a union type, nullable
            //        union type, or annotated union type that has one of the above types in its flattened member
            //        types and the following are not all true, V has a [[StringData]] internal slot S has one of
            //        the following types at position i of its type list, a string type a nullable version of a
            //        string type an annotated type whose inner type is a string type a union type, nullable union
            //        type, or annotated union type that has one of the above types in its flattened member types
            //        and after performing the following steps,
            if let Some(callable) = find(|c| c == AsyncSequence) {
                method = Some(callable);
                values.append(&rust!("let mut method = None;"));
                let eligible = if find(|c| c == String).is_some() {
                    Expr::new("v.is_object() && !v.as_object().is::<libjs_rust::api::StringObject>()")
                } else {
                    Expr::new("v.is_object()")
                };
                //         1. Let method be ? GetMethod(V, %Symbol.asyncIterator%).
                //         2. If method is undefined, then set method to ? GetMethod(V, %Symbol.iterator%).
                //     method is not undefined, then remove from S all other entries.
                tests.append(&rust! {r#"
                    if $eligible {
                        method = crate::bindings::async_sequence::Method::lookup(vm, v)?;
                        if method.is_some() {
                            break 'resolve $callable;
                        }
                    }
                "#});
            }

            //     10. Otherwise: if V is an Object and there is an entry in S that has one of the following types at
            //         position i of its type list, a sequence type a nullable version of any of the above types an
            //         annotated type whose inner type is one of the above types a union type, nullable union type, or
            //         annotated union type that has one of the above types in its flattened member types and after
            //         performing the following steps,
            // AD-HOC: The distinguishability table also puts frozen arrays in the sequence-like category.
            if let Some(callable) = find(|c| c == SequenceLike) {
                method = Some(callable);
                values.append(&rust!("let mut method = None;"));

                //         1. Let method be ? GetMethod(V, %Symbol.iterator%).
                //     method is not undefined, then remove from S all other entries.
                tests.append(&rust! {r#"
                    if v.is_object() {
                        method = conversions::iterator_method(vm, v)?;
                        if method.is_some() {
                            break 'resolve $callable;
                        }
                    }
                "#});
            }

            //     11. Otherwise: if V is an Object and there is an entry in S that has one of the following types at
            //         position i of its type list, a callback interface type a dictionary type a record type object a
            //         nullable version of any of the above types an annotated type whose inner type is one of the above
            //         types a union type, nullable union type, or annotated union type that has one of the above types in
            //         its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| matches!(c, DictionaryLike | Object)) {
                tests.append(&rust!("if v.is_object() { break 'resolve $callable; }"));
            }

            //     12. Otherwise: if V is a Boolean and there is an entry in S that has one of the following types at
            //         position i of its type list, boolean a nullable boolean an annotated type whose inner type is one
            //         of the above types a union type, nullable union type, or annotated union type that has one of the
            //         above types in its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| c == Boolean) {
                tests.append(&rust!("if v.is_boolean() { break 'resolve $callable; }"));
            }

            //     13. Otherwise: if V is a Number and there is an entry in S that has one of the following types at
            //         position i of its type list, a numeric type a nullable numeric type an annotated type whose inner
            //         type is one of the above types a union type, nullable union type, or annotated union type that has
            //         one of the above types in its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| c == Numeric) {
                tests.append(&rust!("if v.is_number() { break 'resolve $callable; }"));
            }

            //     14. Otherwise: if V is a BigInt and there is an entry in S that has one of the following types at
            //         position i of its type list, bigint a nullable bigint an annotated type whose inner type is one of
            //         the above types a union type, nullable union type, or annotated union type that has one of the
            //         above types in its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| c == BigInt) {
                tests.append(&rust!("if v.is_bigint() { break 'resolve $callable; }"));
            }

            //     15. Otherwise: if there is an entry in S that has one of the following types at position i of its type
            //         list, a string type a nullable version of any of the above types an annotated type whose inner type
            //         is one of the above types a union type, nullable union type, or annotated union type that has one
            //         of the above types in its flattened member types then remove from S all other entries.
            let fallback = if let Some(callable) = find(|c| c == String) {
                rust!("$callable")
            //     16. Otherwise: if there is an entry in S that has one of the following types at position i of its type
            //         list, a numeric type a nullable numeric type an annotated type whose inner type is one of the above
            //         types a union type, nullable union type, or annotated union type that has one of the above types in
            //         its flattened member types then remove from S all other entries.
            } else if let Some(callable) = find(|c| c == Numeric) {
                rust!("$callable")
            //     17. Otherwise: if there is an entry in S that has one of the following types at position i of its type
            //         list, boolean a nullable boolean an annotated type whose inner type is one of the above types a
            //         union type, nullable union type, or annotated union type that has one of the above types in its
            //         flattened member types then remove from S all other entries.
            } else if let Some(callable) = find(|c| c == Boolean) {
                rust!("$callable")
            //     18. Otherwise: if there is an entry in S that has one of the following types at position i of its type
            //         list, bigint a nullable bigint an annotated type whose inner type is one of the above types a union
            //         type, nullable union type, or annotated union type that has one of the above types in its flattened
            //         member types then remove from S all other entries.
            } else if let Some(callable) = find(|c| c == BigInt) {
                rust!("$callable")
            //     19. Otherwise: if there is an entry in S that has any at position i of its type list, then remove from
            //         S all other entries.
            } else if let Some((callable, _, _)) = candidates.iter().find(|(_, ty, _)| ty.is_named("any")) {
                rust!("$callable")
            //     20. Otherwise: throw a TypeError.
            } else {
                rust!("return vm.throw_completion(ErrorKind::TypeError, ErrorType::OverloadResolutionFailed, &[]);")
            };
            values.append(&rust! {r#"
                let callable = 'resolve: {
                    $tests
                    $fallback
                };
            "#});
        }

        // 13. Let callable be the operation or extended attribute of the single entry in S.
        let mut branches = Source::default();
        for entry in &entries {
            let callable = entry.callable;
            let parameters = f[callable];
            let mut converted = Source::default();
            // NB: Bind the prefix simultaneously because different signatures may swap argument names.
            let mut renames = Vec::new();
            for j in 0..i {
                let local = Expr::new(local_name(&parameters[j].name));
                let common = Expr::new(local_name(&f[entries[0].callable][j].name));
                if local != common {
                    renames.push((local, common));
                }
            }
            if let [(local, common)] = renames.as_slice() {
                converted.append(&rust!("let $local = $common;"));
            } else if !renames.is_empty() {
                let (locals, common): (Vec<_>, Vec<_>) = renames.into_iter().unzip();
                let locals = Arguments::new(locals);
                let common = Arguments::new(common);
                converted.append(&rust!("let $locals = $common;"));
            }
            let mut i = i;
            // 14. If i = d and method is not undefined, then
            if Some(i) == d && method == Some(callable) {
                //     1. Let V be args[i].
                //     2. Let T be the type at index i in the type list of the remaining entry in S.
                let ty = model.resolve_type(entry.types[i]);

                //     3. Assert: T is a sequence type.
                // AD-HOC: Step 12 also selects async sequences, nullable types and unions.
                let parameter = &parameters[i];

                //     4. Append to values the result of creating a sequence of type T from V and method.
                let mut value = match &ty.kind {
                    TypeKind::Union(_) => {
                        let path = mapper.union_path(&ty)?;
                        // NB: Some(None) preserves a lookup that found no method.
                        let mut args = vec![Expr::new("vm"), Expr::new("v"), Expr::new("Some(method)")];
                        if mapper.classify_union(&ty)?.requires_identifier() {
                            args.push(Expr::new(format!("{:?}", parameter.name)));
                        }
                        format!("{path}::from_js_with_method{}?", Arguments::new(args).inline())
                    }
                    TypeKind::Parameterized { name: kind, parameters } => {
                        let element = &parameters[0];
                        let method = if parameter.optional || ty.nullable {
                            Expr::new(r#"method.expect("sequence overload selected by GetMethod")"#)
                        } else {
                            converted.append(&rust!(
                                r#"let method = method.expect("sequence overload selected by GetMethod");"#
                            ));
                            Expr::new("method")
                        };
                        if kind == "async_sequence" {
                            let convert = async_sequence_converter(mapper, element, &parameter.name)?;
                            format!(
                                "crate::bindings::async_sequence::AsyncSequence::from_method(v, {method}, {convert})"
                            )
                        } else {
                            let function = if kind == "FrozenArray" {
                                "frozen_array_from_iterable"
                            } else {
                                "sequence_from_iterable"
                            };
                            let storage = if mapper.holds_cells(element) {
                                "libjs_rust::api::MarkedVec::new(vm)"
                            } else {
                                "Vec::new()"
                            };
                            let convert =
                                converter(mapper, element, &parameter.name, "value", mapper.brands(&ty), false)?;
                            format!("conversions::{function}(vm, v, {method}, {storage}, {convert})?")
                        }
                    }
                    _ => unreachable!("sequence overload has a sequence-like member"),
                };
                if ty.nullable {
                    let test = if includes_undefined(&ty) {
                        "is_null"
                    } else {
                        "is_nullish"
                    };
                    value = format!("if v.{test}() {{ None }} else {{ Some({value}) }}");
                }
                converted.append(&argument(
                    model,
                    mapper,
                    parameter,
                    i,
                    ArgumentValue::Converted(Expr::new(value)),
                )?);

                //     5. Set i to i + 1.
                i += 1;
                if parameter.variadic {
                    i = argcount;
                }
            }

            // 15. While i < argcount:
            while i < argcount {
                //     1. Let V be args[i].
                //     2. Let type be the type at index i in the type list of the remaining entry in S.
                //     3. Let optionality be the value at index i in the list of optionality values of the remaining entry
                //        in S.
                let parameter = &parameters[i];

                //     4. If optionality is “optional” and V is undefined, then:
                //         1. If the argument at index i is declared with a default value, then append to values that
                //            default value.
                //         2. Otherwise, append to values the special value “missing”.
                //     5. Otherwise, append to values the result of converting V to IDL type type.
                let input = if Some(i) == d {
                    ArgumentValue::Distinguishing
                } else {
                    ArgumentValue::Read
                };
                converted.append(&argument(model, mapper, parameter, i, input)?);

                //     6. Set i to i + 1.
                i += 1;
                if parameter.variadic {
                    break;
                }
            }

            // 16. While i is less than the number of arguments callable is declared to take:
            while i < parameters.len() {
                let parameter = &parameters[i];
                let local = Ident::new(local_name(&parameter.name));
                //     1. If callable’s argument at index i is declared with a default value, then append to values that
                //        default value.
                if let Some(literal) = &parameter.default_value {
                    let default = default_value(model, mapper, &parameter.ty, literal)?;
                    converted.append(&rust!("let $local = $default;"));
                //     2. Otherwise, if callable’s argument at index i is not variadic, then append to values the special
                //        value “missing”.
                } else if !parameter.variadic {
                    converted.append(&rust!("let $local = None;"));
                } else {
                    converted.append(&argument(model, mapper, parameter, i, ArgumentValue::Read)?);
                }
                //     3. Set i to i + 1.
                i += 1;
            }

            // 17. Return the pair <callable, values>.
            let call = &calls[callable];
            if d.is_some() {
                branches.append(&rust! {r#"
                    $callable => {
                        $converted
                        $call
                    }
                "#});
            } else {
                values.append(&converted);
                values.append(call);
            }
        }
        if d.is_some() {
            values.append(&rust! {r#"
                match callable {
                    $branches
                    _ => unreachable!(),
                }
            "#});
        }
        if f.len() == 1 {
            dispatch.append(&values);
            return Ok(dispatch);
        }
        dispatch.append(&rust! {r#"
            $argcount => {
                $values
            }
        "#});
    }
    Ok(rust! {r#"
        match $count {
            $dispatch
            $unmatched
        }
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;
    use crate::syntax::MemberKind;

    fn emit(source: &str) -> Result<String, String> {
        let modules = [Module::parse(SourceFile {
            path: "DOM/A.idl".to_owned(),
            text: source.to_owned(),
        })?];
        let model = Model::resolve(&modules)?;
        let f: Vec<_> = model.interfaces["A"]
            .members
            .iter()
            .map(|usage| {
                let MemberKind::Operation { arguments, .. } = &usage.member.kind else {
                    panic!("expected operation")
                };
                arguments.as_slice()
            })
            .collect();
        let calls: Vec<_> = (0..f.len()).map(|index| rust!("invoke($index)")).collect();
        Ok(overload_resolution_algorithm(&model, &TypeMapper::new(&model), &f, "f", &calls)?.into_string())
    }

    #[test]
    fn async_sequences_exclude_boxed_strings_only_with_a_string_candidate() {
        let output =
            emit("interface A { undefined f(async_sequence<long> items); undefined f(DOMString label); };").unwrap();
        let guard = output
            .find("!v.as_object().is::<libjs_rust::api::StringObject>()")
            .unwrap();
        let lookup = output.find("async_sequence::Method::lookup(vm, v)").unwrap();
        assert!(guard < lookup);
        assert_eq!(output.matches("Method::lookup").count(), 1);
        assert!(output.contains("AsyncSequence::from_method(v, method, |cx, value|"));
        assert!(!output.contains("AsyncSequence::from_js("));

        let output =
            emit("interface A { undefined f(async_sequence<long> items); undefined f(boolean flag); };").unwrap();
        assert!(!output.contains("StringObject"));
        assert!(output.contains("Method::lookup(vm, v)"));
    }

    #[test]
    fn unions_reuse_both_successful_and_missing_iterator_lookups() {
        for (sequence, lookup) in [
            ("sequence<long>", "iterator_method(vm, v)"),
            ("FrozenArray<long>", "iterator_method(vm, v)"),
            ("async_sequence<long>", "Method::lookup(vm, v)"),
        ] {
            let output = emit(&format!(
                "typedef ({sequence} or DOMString) Input;
                 interface A {{ undefined f(Input value); undefined f(boolean flag); }};"
            ))
            .unwrap();
            assert_eq!(output.matches(lookup).count(), 1);
            assert!(output.contains("Input::from_js_with_method(vm, v, Some(method))?"));
            assert!(!output.contains("Input as conversions::FromJs"));
        }
    }

    #[test]
    fn optional_and_nullable_iterables_keep_their_native_wrappers() {
        let output =
            emit("interface A { undefined f(optional FrozenArray<long>? items); undefined f(boolean flag); };")
                .unwrap();
        assert!(output.contains("let idl_items = if v.is_undefined()"));
        assert!(output.contains("Some(if v.is_nullish() { None } else { Some(conversions::frozen_array_from_iterable"));
        assert!(!output.contains("frozen_array_from_js"));
        let output =
            emit("interface A { undefined f(optional sequence<long> items = []); undefined f(boolean flag); };")
                .unwrap();
        assert!(output.contains("Vec::new()"));
        assert!(output.contains("sequence_from_iterable"));
    }

    #[test]
    fn variadic_iterables_reuse_only_the_first_method() {
        let output =
            emit("interface A { undefined f(sequence<long>... items); undefined f(boolean flag, long tail); };")
                .unwrap();
        let first = output
            .find("idl_items.push(conversions::sequence_from_iterable(vm, v, method")
            .unwrap();
        let rest = output[first..].find("for i in 1..vm.argument_count()").unwrap();
        assert!(output[first + rest..].contains("idl_items.push(conversions::sequence_from_js(vm, v,"));
    }

    #[test]
    fn bigint_matches_before_string_and_is_the_last_primitive_fallback() {
        let output = emit("interface A { undefined f(DOMString value); undefined f(bigint count); };").unwrap();
        assert!(output.contains("if v.is_bigint() { break 'resolve 1; }"));
        assert!(output.contains("as conversions::FromJs>::from_js(vm, v)?"));
        let output = emit("interface A { undefined f(object value); undefined f(bigint count); };").unwrap();
        let resolution = output.split_once("if v.is_bigint() { break 'resolve 1; }").unwrap().1;
        assert!(resolution.trim_start().starts_with('1'));
    }

    #[test]
    fn converts_the_common_prefix_once_before_lookup() {
        let output = emit(
            "dictionary Options { required long id; };
             interface A {
                 undefined f(DOMString input, sequence<long> values);
                 undefined f(DOMString source, Options options);
             };",
        )
        .unwrap();
        assert_eq!(output.matches("to_dom_string").count(), 1);
        assert_eq!(output.matches("iterator_method").count(), 1);
        assert_eq!(output.matches("vm.argument(1)").count(), 1);
        assert!(output.find("to_dom_string").unwrap() < output.find("vm.argument(1)").unwrap());
        assert!(output.contains("method = conversions::iterator_method(vm, v)?;"));
        assert!(output.contains("let idl_values = conversions::sequence_from_iterable("));
        assert!(!output.contains("sequence_from_js("));
        assert!(output.contains("let idl_source = idl_input;"));
        assert!(output.contains("let idl_options = <crate::dom::a::Options as conversions::FromJs>::from_js(vm, v)?;"));
    }

    #[test]
    fn binds_swapped_prefix_names_simultaneously() {
        let output = emit(
            "interface A {
                 undefined f(long a, long b, DOMString c);
                 undefined f(long b, long a, long c);
             };",
        )
        .unwrap();
        assert!(output.contains("let (idl_b, idl_a) = (idl_a, idl_b);"));
    }

    #[test]
    fn chooses_arity_before_converting_and_fills_missing_defaults() {
        let output = emit(
            "interface A {
                 undefined f(boolean flag, optional long count = 3);
                 undefined f(DOMString name);
             };",
        )
        .unwrap();
        assert!(output.contains("match vm.argument_count().min(2)"));
        assert!(output.find("match vm.argument_count()").unwrap() < output.find("vm.argument(0)").unwrap());
        assert!(output.contains("if v.is_boolean() { break 'resolve 0; }"));
        assert!(output.contains("let idl_count = 3_i32;"));
        assert!(output.contains("let idl_count = if v.is_undefined()"));
    }

    #[test]
    fn distinguishes_typed_arrays_by_kind() {
        let output =
            emit("interface A { undefined f(Uint8Array bytes); undefined f(Float32Array samples); };").unwrap();
        assert!(output.contains("TypedArrayKind::Uint8Array => break 'resolve 0"));
        assert!(output.contains("TypedArrayKind::Float32Array => break 'resolve 1"));
    }

    #[test]
    fn object_overloads_need_only_one_object_check() {
        let output = emit(
            "typedef (object or DOMString) AlgorithmIdentifier;
             interface A {
                 undefined f(optional unsigned long? length = null);
                 undefined f(AlgorithmIdentifier algorithm);
             };",
        )
        .unwrap();
        let resolution = output
            .split_once("let callable =")
            .unwrap()
            .1
            .split_once("match callable")
            .unwrap()
            .0;
        assert_eq!(resolution.matches("break 'resolve").count(), 3);
        assert!(resolution.contains("if v.is_nullish() { break 'resolve 0; }"));
        assert!(resolution.contains("if v.is_object() { break 'resolve 1; }"));
        assert!(resolution.contains("if v.is_number() { break 'resolve 0; }"));
    }

    #[test]
    fn checks_optional_before_nullable_then_object() {
        let output = emit(
            "dictionary Options { required long id; };
             interface A { undefined f(optional DOMString text); undefined f(Options options); };",
        )
        .unwrap();
        assert!(output.find("v.is_undefined()").unwrap() < output.find("v.is_nullish()").unwrap());
        assert!(output.find("v.is_nullish()").unwrap() < output.find("v.is_object()").unwrap());
    }

    #[test]
    fn dictionary_union_matches_null_before_string_fallback() {
        let output = emit(
            "dictionary Options { required long id; };
             typedef (Options or long) Input;
             interface A { undefined f(DOMString text); undefined f(Input input); };",
        )
        .unwrap();
        assert!(output.contains("if v.is_nullish() { break 'resolve 1; }"));
        assert!(output.contains("if v.is_object() { break 'resolve 1; }"));
    }

    #[test]
    fn callable_precedes_dictionary_like_objects() {
        for object in ["Options", "record<DOMString, long>", "Listener"] {
            let output = emit(&format!(
                "dictionary Options {{ required long id; }};
                 callback interface Listener {{ undefined handle(); }};
                 callback Function = undefined ();
                 interface A {{ undefined f({object} options); undefined f(Function callback); }};"
            ))
            .unwrap();
            let callable = output.find("if v.is_function() { break 'resolve 1; }").unwrap();
            let plain_object = output.find("if v.is_object() { break 'resolve 0; }").unwrap();
            assert!(callable < plain_object);
        }
    }

    #[test]
    fn excess_arguments_exclude_the_longest_fixed_overload() {
        let output =
            emit("interface A { undefined f(long... values); undefined f(DOMString x, boolean y); };").unwrap();
        assert!(output.contains("match vm.argument_count().min(3)"));
        let (shorter, excess) = output.split_once("3 => {").unwrap();
        assert!(shorter.contains("invoke(1)"));
        assert!(!excess.contains("invoke(1)"));
        assert!(!excess.contains("let callable ="));
        assert!(excess.contains("for i in 0..vm.argument_count()"));
        assert!(excess.contains("idl_values.push(conversions::to_long(vm, v)?);"));
        assert!(excess.contains("invoke(0)"));
    }

    #[test]
    fn excess_arguments_still_distinguish_variadic_overloads() {
        let output = emit(
            "interface A {
                undefined f(long x, boolean... flags);
                undefined f(DOMString... strings);
                undefined f(boolean x, long y);
            };",
        )
        .unwrap();
        let (shorter, excess) = output.split_once("3 => {").unwrap();
        assert!(shorter.contains("invoke(2)"));
        assert!(!excess.contains("invoke(2)"));
        assert!(excess.contains("if v.is_number() { break 'resolve 0; }"));
        assert!(excess.contains("for i in 1..vm.argument_count()"));
        assert!(excess.contains("invoke(0)"));
        assert!(excess.contains("idl_strings.push(conversions::to_dom_string(vm, v)?);"));
        assert_eq!(excess.matches("for i in 1..vm.argument_count()").count(), 2);
        assert!(excess.contains("invoke(1)"));
    }

    #[test]
    fn rejects_indistinguishable_overloads() {
        let error = emit("interface A { undefined f(long value); undefined f(double value); };").unwrap_err();
        assert!(error.contains("no distinguishing argument index"));
    }
}

#[cfg(test)]
mod iterator_tests;
