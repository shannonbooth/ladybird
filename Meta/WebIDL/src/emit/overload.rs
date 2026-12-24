/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use indexmap::IndexMap;

use super::argument::{ArgumentValue, argument, async_sequence_converter, buffer_rules, converter, default_value};
use super::source::Inline;
use super::{Arguments, Expr, Ident, Literal, Source, rust};
use crate::names::{definition_path, local_name};
use crate::overloads::{
    Category, Optionality, category, compute_the_effective_overload_set, distinguishing_argument_index,
    includes_a_dictionary_type, includes_a_nullable_type, includes_undefined,
};
use crate::syntax::{Argument, Type, TypeKind, TypeName};
use crate::types::{BufferUnion, RustType, TypeMapper, UseSite};

fn member_types(ty: &Type) -> Vec<&Type> {
    match &ty.kind {
        TypeKind::Union(members) => members.iter().flat_map(member_types).collect(),
        _ => vec![ty],
    }
}

fn object_conversion(mapper: &TypeMapper<'_, '_>, parameter: &Argument) -> Result<Option<Expr>, String> {
    let ty = mapper.model.resolve_type(&parameter.ty);
    if parameter.is_optional()
        || ty.nullable
        || ty
            .extended_attributes
            .0
            .iter()
            .chain(&parameter.extended_attributes.0)
            .any(|attribute| !matches!(attribute.name.as_str(), "AllowShared" | "AllowResizable"))
    {
        return Ok(None);
    }
    let conversion = match mapper.rust_type(&ty, UseSite::Conversion)? {
        RustType::Exact(path) => {
            format!("crate::bindings::interface::implementation_if_wrapper::<{path}>(v.as_object())")
        }
        RustType::TypedArray(name) => {
            let rules = buffer_rules(&ty, &parameter.extended_attributes);
            format!("conversions::typed_array_if(vm, v.as_object(), libjs_rust::api::TypedArrayKind::{name}, {rules})?")
        }
        RustType::Buffer(BufferUnion::BufferSource) => {
            let members = member_types(&ty);
            let includes = |expected| {
                members
                    .iter()
                    .any(|member| matches!(&member.kind, TypeKind::Named(name) if *name == expected))
            };
            if members.len() != crate::syntax::TYPED_ARRAY_TYPES.len() + 2
                || !includes(TypeName::ArrayBuffer)
                || !includes(TypeName::DataView)
                || !crate::syntax::TYPED_ARRAY_TYPES
                    .iter()
                    .all(|name| includes(TypeName::TypedArray(name)))
                || includes_a_nullable_type(&ty)
            {
                return Ok(None);
            }
            let rules = buffer_rules(&ty, &parameter.extended_attributes);
            format!("conversions::buffer_source_for_overload(vm, v.as_object(), {rules})?")
        }
        _ => return Ok(None),
    };
    Ok(Some(Expr::new(conversion)))
}

pub struct Overload<'a, T = Source> {
    pub parameters: &'a [Argument],
    pub call: T,
}

// https://webidl.spec.whatwg.org/#dfn-overload-resolution-algorithm
pub fn overload_resolution_algorithm(
    mapper: &TypeMapper<'_, '_>,
    f: &[Overload<'_>],
    name: &str,
) -> Result<Source, String> {
    let model = mapper.model;
    use Category::*;

    if f.is_empty() {
        return Err(format!("{name}: empty overload group"));
    }
    // NB: One argument beyond the longest fixed signature leaves only variadic candidates.
    let parameters = f.iter().map(|overload| overload.parameters);
    let first_variadic_only_arity = parameters
        .clone()
        .filter(|arguments| !arguments.last().is_some_and(Argument::is_variadic))
        .map(|arguments| arguments.len() + 1)
        .max()
        .unwrap_or(0);
    let s = compute_the_effective_overload_set(parameters, first_variadic_only_arity);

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
                rust! {dispatch, r#"
                    if vm.argument_count() < 1 {
                        return vm.throw_completion(ErrorKind::TypeError, ErrorType::BadArgCountOne, &[&$name]);
                    }
                "#}
            } else if required > 1 {
                rust! {dispatch, r#"
                    if vm.argument_count() < $required {
                        return vm.throw_completion(ErrorKind::TypeError, ErrorType::BadArgCountMany, &[&$name, &$required]);
                    }
                "#}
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
            let parameter = &f[entries[0].callable].parameters[i];

            //     4. If optionality is “optional” and V is undefined, then:
            //         1. If the argument at index i is declared with a default value, then append to values that
            //            default value.
            //         2. Otherwise, append to values the special value “missing”.
            //     5. Otherwise, append to values the result of converting V to IDL type type.
            values.append(&argument(mapper, parameter, i, ArgumentValue::Read)?);

            //     6. Set i to i + 1.
            i += 1;
        }

        let mut tests = Vec::new();
        let mut selected = Vec::new();
        let mut fallback = Some(entries[0].callable);

        // 12. If i = d, then:
        if Some(i) == d {
            //     1. Let V be args[i].
            //     Note: This is the argument that will be used to resolve which overload is selected.
            let types: Vec<_> = entries.iter().map(|entry| model.resolve_type(entry.types[i])).collect();
            if types.iter().any(|ty| ty.is_any_or_object()) {
                rust!(values, "let argument = vm.script_argument($i);");
                rust!(values, "let v = argument.raw();");
            } else {
                rust!(values, "let v = vm.argument($i);");
            }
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
            // NB: Specific object tests take precedence over other object matches.
            let mut cases: IndexMap<usize, Vec<&str>> = IndexMap::new();
            let nullish = types
                .iter()
                .position(|ty| includes_a_nullable_type(ty) || includes_a_dictionary_type(model, ty))
                .map(|index| entries[index].callable);

            //     2. If V is undefined, and there is an entry in S whose list of optionality values has “optional” at
            //        index i, then remove from S all other entries.
            let optional = entries
                .iter()
                .find(|entry| entry.optionality_values[i] == Optionality::Optional)
                .map(|entry| entry.callable);
            if let Some(callable) = optional
                && optional != nullish
            {
                cases.entry(callable).or_default().push("v.is_undefined()");
            }

            //     3. Otherwise: if V is null or undefined, and there is an entry in S that has one of the following types
            //        at position i of its type list, a nullable type a dictionary type an annotated type whose inner type
            //        is one of the above types a union type or annotated union type that includes a nullable type or that
            //        has a dictionary type in its flattened members then remove from S all other entries.
            if let Some(callable) = nullish {
                let test = if optional.is_some() && optional != nullish {
                    "v.is_null()"
                } else {
                    "v.is_nullish()"
                };
                cases.entry(callable).or_default().push(test);
            }

            let mut objects: IndexMap<usize, Vec<std::string::String>> = IndexMap::new();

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
                    objects.entry(callable).or_default().push(format!(
                        "crate::bindings::interface::is_wrapper_of::<{path}>(&v.as_object())"
                    ));
                }
            }

            //     5. Otherwise: if V is an Object, V has an [[ArrayBufferData]] internal slot, and there is an entry in S
            //        that has one of the following types at position i of its type list, ArrayBuffer SharedArrayBuffer
            //        object a nullable version of either of the above types an annotated type whose inner type is one of
            //        the above types a union type, nullable union type, or annotated union type that has one of the above
            //        types in its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| matches!(c, InterfaceLike("ArrayBuffer" | "SharedArrayBuffer"))) {
                objects
                    .entry(callable)
                    .or_default()
                    .push("v.as_object().is::<libjs_rust::api::ArrayBuffer>()".to_owned());
            }

            //     6. Otherwise: if V is an Object, V has a [[DataView]] internal slot, and there is an entry in S that
            //        has one of the following types at position i of its type list, DataView object a nullable version of
            //        either of the above types an annotated type whose inner type is one of the above types a union type,
            //        nullable union type, or annotated union type that has one of the above types in its flattened member
            //        types then remove from S all other entries.
            if let Some(callable) = find(|c| matches!(c, InterfaceLike("DataView"))) {
                objects
                    .entry(callable)
                    .or_default()
                    .push("v.as_object().is::<libjs_rust::api::DataView>()".to_owned());
            }

            //     7. Otherwise: if V is an Object, V has a [[TypedArrayName]] internal slot, and there is an entry in S
            //        that has one of the following types at position i of its type list, a typed array type whose name is
            //        equal to the value of V’s [[TypedArrayName]] internal slot object a nullable version of either of
            //        the above types an annotated type whose inner type is one of the above types a union type, nullable
            //        union type, or annotated union type that has one of the above types in its flattened member types
            //        then remove from S all other entries.
            let mut kinds: IndexMap<usize, Vec<&str>> = IndexMap::new();
            for &name in crate::syntax::TYPED_ARRAY_TYPES {
                if let Some(&(callable, _, _)) = candidates
                    .iter()
                    .find(|(_, _, category)| *category == Some(InterfaceLike(name)))
                {
                    kinds.entry(callable).or_default().push(name);
                }
            }
            for (callable, names) in kinds {
                let test = if names.len() == crate::syntax::TYPED_ARRAY_TYPES.len() {
                    "v.as_object().is::<libjs_rust::api::TypedArrayBase>()".to_owned()
                } else {
                    let kinds = names
                        .iter()
                        .map(|name| format!("libjs_rust::api::TypedArrayKind::{name}"))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    format!(
                        "v.as_object().downcast::<libjs_rust::api::TypedArrayBase>().is_some_and(|array| matches!(array.kind(), {kinds}))"
                    )
                };
                objects.entry(callable).or_default().push(test);
            }
            for (callable, checks) in objects {
                let check = if let Some(conversion) = object_conversion(mapper, &f[callable].parameters[i])? {
                    selected.push(callable);
                    format!("let Some(selected) = {conversion}")
                } else if checks.len() == 1 {
                    checks[0].clone()
                } else {
                    format!("({})", checks.join(" || "))
                };
                tests.push((callable, Expr::new(format!("v.is_object() && {check}"))));
            }

            //     8. Otherwise: if IsCallable(V) is true, and there is an entry in S that has one of the following types
            //        at position i of its type list, a callback function type object a nullable version of any of the
            //        above types an annotated type whose inner type is one of the above types a union type, nullable
            //        union type, or annotated union type that has one of the above types in its flattened member types
            //        then remove from S all other entries.
            let callback = find(|c| matches!(c, CallbackFunction(_)));
            if let Some(callable) = callback {
                tests.push((callable, Expr::new("v.is_function()")));
            }

            let mut iterator = |callable: usize, eligible: &str, lookup: &str| {
                method = Some(callable);
                let parameter = &f[callable].parameters[i];
                let ty = model.resolve_type(&parameter.ty);
                let test = if parameter.is_optional() || ty.nullable || matches!(ty.kind, TypeKind::Union(_)) {
                    // NB: Another category can select this same argument even if GetMethod found nothing.
                    rust!(values, "let mut method = None;");
                    format!("{eligible} && {{ method = {lookup}?; method.is_some() }}")
                } else {
                    format!("{eligible} && let Some(method) = {lookup}?")
                };
                tests.push((callable, Expr::new(test)));
            };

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
                let eligible = if find(|c| c == String).is_some() {
                    "v.is_object() && !v.as_object().is::<libjs_rust::api::StringObject>()"
                } else {
                    "v.is_object()"
                };
                //         1. Let method be ? GetMethod(V, %Symbol.asyncIterator%).
                //         2. If method is undefined, then set method to ? GetMethod(V, %Symbol.iterator%).
                //     method is not undefined, then remove from S all other entries.
                iterator(
                    callable,
                    eligible,
                    "crate::bindings::async_sequence::Method::lookup(vm, v)",
                );
            }

            //     10. Otherwise: if V is an Object and there is an entry in S that has one of the following types at
            //         position i of its type list, a sequence type a nullable version of any of the above types an
            //         annotated type whose inner type is one of the above types a union type, nullable union type, or
            //         annotated union type that has one of the above types in its flattened member types and after
            //         performing the following steps,
            // AD-HOC: The distinguishability table also puts frozen arrays in the sequence-like category.
            if let Some(callable) = find(|c| c == SequenceLike) {
                //         1. Let method be ? GetMethod(V, %Symbol.iterator%).
                //     method is not undefined, then remove from S all other entries.
                iterator(callable, "v.is_object()", "conversions::iterator_method(vm, v)");
            }

            //     11. Otherwise: if V is an Object and there is an entry in S that has one of the following types at
            //         position i of its type list, a callback interface type a dictionary type a record type object a
            //         nullable version of any of the above types an annotated type whose inner type is one of the above
            //         types a union type, nullable union type, or annotated union type that has one of the above types in
            //         its flattened member types then remove from S all other entries.
            let object = find(|c| matches!(c, DictionaryLike | Object));
            if let Some(callable) = object {
                cases.entry(callable).or_default().push("v.is_object()");
            }

            //     12. Otherwise: if V is a Boolean and there is an entry in S that has one of the following types at
            //         position i of its type list, boolean a nullable boolean an annotated type whose inner type is one
            //         of the above types a union type, nullable union type, or annotated union type that has one of the
            //         above types in its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| c == Boolean) {
                cases.entry(callable).or_default().push("v.is_boolean()");
            }

            //     13. Otherwise: if V is a Number and there is an entry in S that has one of the following types at
            //         position i of its type list, a numeric type a nullable numeric type an annotated type whose inner
            //         type is one of the above types a union type, nullable union type, or annotated union type that has
            //         one of the above types in its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| c == Numeric) {
                cases.entry(callable).or_default().push("v.is_number()");
            }

            //     14. Otherwise: if V is a BigInt and there is an entry in S that has one of the following types at
            //         position i of its type list, bigint a nullable bigint an annotated type whose inner type is one of
            //         the above types a union type, nullable union type, or annotated union type that has one of the
            //         above types in its flattened member types then remove from S all other entries.
            if let Some(callable) = find(|c| c == BigInt) {
                cases.entry(callable).or_default().push("v.is_bigint()");
            }

            //     15. Otherwise: if there is an entry in S that has one of the following types at position i of its type
            //         list, a string type a nullable version of any of the above types an annotated type whose inner type
            //         is one of the above types a union type, nullable union type, or annotated union type that has one
            //         of the above types in its flattened member types then remove from S all other entries.
            fallback = if let Some(callable) = find(|c| c == String) {
                Some(callable)
            //     16. Otherwise: if there is an entry in S that has one of the following types at position i of its type
            //         list, a numeric type a nullable numeric type an annotated type whose inner type is one of the above
            //         types a union type, nullable union type, or annotated union type that has one of the above types in
            //         its flattened member types then remove from S all other entries.
            } else if let Some(callable) = find(|c| c == Numeric) {
                Some(callable)
            //     17. Otherwise: if there is an entry in S that has one of the following types at position i of its type
            //         list, boolean a nullable boolean an annotated type whose inner type is one of the above types a
            //         union type, nullable union type, or annotated union type that has one of the above types in its
            //         flattened member types then remove from S all other entries.
            } else if let Some(callable) = find(|c| c == Boolean) {
                Some(callable)
            //     18. Otherwise: if there is an entry in S that has one of the following types at position i of its type
            //         list, bigint a nullable bigint an annotated type whose inner type is one of the above types a union
            //         type, nullable union type, or annotated union type that has one of the above types in its flattened
            //         member types then remove from S all other entries.
            } else if let Some(callable) = find(|c| c == BigInt) {
                Some(callable)
            //     19. Otherwise: if there is an entry in S that has any at position i of its type list, then remove from
            //         S all other entries.
            } else if let Some((callable, _, _)) = candidates.iter().find(|(_, ty, _)| ty.is(TypeName::Any)) {
                Some(*callable)
            //     20. Otherwise: throw a TypeError.
            } else {
                None
            };

            // NB: Keep specific object matches ahead of competing callback or observable iterator checks.
            let other_object = object.or(fallback);
            if method.is_none() && (callback.is_none() || callback == other_object) {
                tests.retain(|(callable, _)| Some(*callable) != other_object);
            }
            for (callable, conditions) in cases {
                if Some(callable) == fallback {
                    continue;
                }
                let condition = conditions.join(" || ");
                // NB: Primitive checks are disjoint from all object checks.
                if Some(callable) != object
                    && let Some((_, test)) = tests.iter_mut().find(|(target, _)| *target == callable)
                {
                    *test = Expr::new(format!("{test} || {condition}"));
                } else {
                    tests.push((callable, Expr::new(condition)));
                }
            }
        }

        // 13. Let callable be the operation or extended attribute of the single entry in S.
        let mut bodies = vec![Source::default(); f.len()];
        for entry in &entries {
            let callable = entry.callable;
            let parameters = f[callable].parameters;
            let mut converted = Source::default();
            // NB: Bind the prefix simultaneously because different signatures may swap argument names.
            let mut renames = Vec::new();
            let prefix = &f[entries[0].callable].parameters[..i];
            for (parameter, first) in parameters.iter().zip(prefix) {
                let local = Expr::new(local_name(&parameter.name));
                let common = Expr::new(local_name(&first.name));
                if local != common {
                    renames.push((local, common));
                }
            }
            if let [(local, common)] = renames.as_slice() {
                rust!(converted, "let $local = $common;");
            } else if !renames.is_empty() {
                let (locals, common): (Vec<_>, Vec<_>) = renames.into_iter().unzip();
                let locals = Arguments::new(locals);
                let common = Arguments::new(common);
                rust!(converted, "let $locals = $common;");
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
                    TypeKind::Sequence(element) | TypeKind::AsyncSequence(element) | TypeKind::FrozenArray(element) => {
                        let method = if parameter.is_optional() || ty.nullable {
                            Expr::new(r#"method.expect("sequence overload selected by GetMethod")"#)
                        } else {
                            Expr::new("method")
                        };
                        if matches!(ty.kind, TypeKind::AsyncSequence(_)) {
                            let convert =
                                async_sequence_converter(mapper, element, &Expr::string_literal(&parameter.name))?;
                            format!(
                                "crate::bindings::async_sequence::AsyncSequence::from_method(v, {method}, {convert})"
                            )
                        } else {
                            let function = if ty.is_frozen_array() {
                                "frozen_array_from_iterable"
                            } else {
                                "sequence_from_iterable"
                            };
                            let storage = if mapper.holds_cells(element) {
                                "libjs_rust::api::MarkedVec::new(vm)"
                            } else {
                                "Vec::new()"
                            };
                            let convert = converter(
                                mapper,
                                element,
                                &Expr::string_literal(&parameter.name),
                                "value",
                                mapper.brands(&ty),
                                false,
                            )?;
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
                    mapper,
                    parameter,
                    i,
                    ArgumentValue::Converted(Expr::new(value)),
                )?);

                //     5. Set i to i + 1.
                i += 1;
                if parameter.is_variadic() {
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
                let input = if Some(i) == d && selected.contains(&callable) {
                    // NB: Bind the parameter only after renaming any common prefix that used its name.
                    ArgumentValue::Converted(Expr::new("selected"))
                } else if Some(i) == d {
                    ArgumentValue::Distinguishing
                } else {
                    ArgumentValue::Read
                };
                converted.append(&argument(mapper, parameter, i, input)?);

                //     6. Set i to i + 1.
                i += 1;
                if parameter.is_variadic() {
                    break;
                }
            }

            // 16. While i is less than the number of arguments callable is declared to take:
            while i < parameters.len() {
                let parameter = &parameters[i];
                let local = Ident::new(local_name(&parameter.name));
                //     1. If callable’s argument at index i is declared with a default value, then append to values that
                //        default value.
                if let Some(literal) = parameter.default_value() {
                    let default = default_value(mapper, &parameter.ty, literal, UseSite::Argument)?;
                    rust!(converted, "let $local = $default;");
                //     2. Otherwise, if callable’s argument at index i is not variadic, then append to values the special
                //        value “missing”.
                } else if !parameter.is_variadic() {
                    rust!(converted, "let $local = None;");
                } else {
                    converted.append(&argument(mapper, parameter, i, ArgumentValue::Read)?);
                }
                //     3. Set i to i + 1.
                i += 1;
            }

            // 17. Return the pair <callable, values>.
            converted.append(&f[callable].call);
            bodies[callable] = converted;
        }
        let otherwise = match fallback {
            Some(callable) => &bodies[callable],
            None => &rust!("vm.throw_completion(ErrorKind::TypeError, ErrorType::OverloadResolutionFailed, &[])"),
        };
        if tests.is_empty() {
            values.append(otherwise);
        } else {
            for (index, (callable, test)) in tests.into_iter().enumerate() {
                if index == 0 {
                    rust!(values, "if $test {");
                } else {
                    rust!(values, "} else if $test {");
                }
                values.block(4, &bodies[callable]);
            }
            rust! {values, r#"
                } else {
                    $otherwise
                }
            "#}
        }
        if f.len() == 1 {
            dispatch.append(&values);
            return Ok(dispatch);
        }
        rust! {dispatch, r#"
            $argcount => {
                $values
            }
        "#}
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
    use crate::resolve::{Model, Module};
    use crate::syntax::MemberKind;

    fn emit(source: &str) -> Result<String, String> {
        let modules = [Module::fixture("DOM/A.idl", source)?];
        let model = Model::resolve(&modules)?;
        let f: Vec<_> = model.interfaces["A"]
            .members
            .iter()
            .enumerate()
            .map(|(index, usage)| {
                let MemberKind::Operation { arguments, .. } = &usage.member.kind else {
                    panic!("expected operation")
                };
                Overload {
                    parameters: arguments,
                    call: rust!("invoke($index)"),
                }
            })
            .collect();
        Ok(overload_resolution_algorithm(&TypeMapper::new(&model), &f, "f")?.into_string())
    }

    #[test]
    fn omitted_and_undefined_any_arguments_use_the_same_world_value() {
        let output =
            emit("interface A { undefined f(optional any value = null); undefined f(long a, long b); };").unwrap();
        let (omitted, supplied) = output.split_once("1 => {").unwrap();
        assert!(omitted.contains("let idl_value = crate::bindings::world::Value::NULL;"));
        assert!(supplied.contains("if argument.is_undefined()"));
        assert!(supplied.contains("crate::bindings::world::Value::NULL"));
    }

    #[test]
    fn object_overloads_reuse_the_branded_slot() {
        let output = emit("interface A { undefined f(object value); undefined f(DOMString value); };").unwrap();
        assert_eq!(output.matches("vm.script_argument(0)").count(), 1);
        assert!(output.contains("let v = argument.raw();"));
        assert!(output.contains("argument.to_object(vm)?"));
        assert!(!output.contains("vm.argument(0)"));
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
        assert!(output.contains("if v.is_bigint() {"));
        assert!(output.contains("as conversions::FromJs>::from_js(vm, v)?"));
        let output = emit("interface A { undefined f(object value); undefined f(bigint count); };").unwrap();
        assert!(!output.contains("v.is_bigint()"));
        let (object, fallback) = output.split_once("} else {").unwrap();
        assert!(object.contains("if v.is_object() {"));
        assert!(fallback.contains("let idl_count ="));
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
        assert!(output.contains("if v.is_object() && let Some(method) = conversions::iterator_method(vm, v)? {"));
        assert!(output.contains("} else if v.is_nullish() || v.is_object() {"));
        assert!(!output.contains("method.expect"));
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
        assert!(output.contains("if v.is_boolean() {"));
        assert!(output.contains("let idl_count = 3_i32;"));
        assert!(output.contains("let idl_count = if v.is_undefined()"));
    }

    #[test]
    fn distinguishes_typed_arrays_by_kind() {
        let output =
            emit("interface A { undefined f(Uint8Array bytes); undefined f(Float32Array samples); };").unwrap();
        let (bytes, samples) = output.split_once("} else if ").unwrap();
        assert!(bytes.contains("TypedArrayKind::Uint8Array"));
        assert!(bytes.contains("invoke(0)"));
        assert!(samples.contains("TypedArrayKind::Float32Array"));
        assert!(samples.contains("invoke(1)"));
        assert!(samples.contains("} else {"));
        assert!(samples.contains("ErrorType::OverloadResolutionFailed"));
    }

    #[test]
    fn a_required_leaf_interface_binds_the_checked_object() {
        let output = emit(
            "[ImplementedIn=Rust] interface Directory {};
             interface A { undefined f(DOMString name); undefined f(Directory parent); };",
        )
        .unwrap();
        assert!(output.contains("if v.is_object() && let Some(selected) = crate::bindings::interface::implementation_if_wrapper::<crate::dom::a::Directory>(v.as_object())"));
        assert!(output.contains("let idl_parent = selected;"));
        assert!(!output.contains("to_interface::"));
        assert!(!output.contains("is_wrapper_of::"));
    }

    #[test]
    fn retaining_a_checked_interface_does_not_shadow_the_prefix() {
        let output = emit(
            "[ImplementedIn=Rust] interface Directory {};
             interface A { undefined f(long parent, DOMString name); undefined f(long count, Directory parent); };",
        )
        .unwrap();
        let prefix = output.find("let idl_count = idl_parent;").unwrap();
        let selected = output.find("let idl_parent = selected;").unwrap();
        assert!(prefix < selected);
    }

    #[test]
    fn a_nullable_interface_still_converts_null() {
        let output = emit(
            "[ImplementedIn=Rust] interface Directory {};
             interface A { undefined f(DOMString name); undefined f(Directory? parent); };",
        )
        .unwrap();
        assert!(!output.contains("implementation_if_wrapper"));
        assert!(output.contains("is_wrapper_of::<crate::dom::a::Directory>"));
        assert!(output.contains("|| v.is_nullish()"));
        assert!(output.contains("to_interface::<crate::dom::a::Directory>"));
    }

    #[test]
    fn a_typed_array_overload_checks_the_kind_and_buffer_once() {
        let output = emit(
            "typedef Uint8ClampedArray ImageDataArray;
             interface A { undefined f(unsigned long width); undefined f([AllowShared, AllowResizable] ImageDataArray pixels); };"
        ).unwrap();
        assert_eq!(output.matches("TypedArrayKind::Uint8ClampedArray").count(), 1);
        assert!(output.contains("let Some(selected) = conversions::typed_array_if(vm, v.as_object(),"));
        assert!(output.contains("allow_shared: true, allow_resizable: true"));
        assert!(output.contains("let idl_pixels = selected;"));
        assert!(!output.contains("to_typed_array("));
        assert!(!output.contains("v.is_number()"));
        assert!(output.contains("let idl_width = conversions::to_unsigned_long(vm, v)?;"));
    }

    #[test]
    fn a_complete_buffer_source_binds_the_checked_union() {
        let types = crate::syntax::TYPED_ARRAY_TYPES.join(" or ");
        let output = emit(&format!(
            "typedef (DataView or {types}) ArrayBufferView;
             typedef (ArrayBufferView or ArrayBuffer) BufferSource;
             [ImplementedIn=Rust] interface Module {{}};
             interface A {{ undefined f(BufferSource bytes); undefined f(Module moduleObject); }};"
        ))
        .unwrap();
        assert_eq!(output.matches("buffer_source_for_overload(").count(), 1);
        assert!(output.contains("let idl_bytes = selected;"));
        assert!(output.contains("let idl_module_object = selected;"));
        assert!(!output.contains("to_buffer_source("));
        assert!(!output.contains("TypedArrayKind::"));
        assert!(!output.contains("is::<libjs_rust::api::ArrayBuffer>()"));
        assert!(output.contains("ErrorType::OverloadResolutionFailed"));

        let partial = emit(
            "typedef (DataView or ArrayBuffer) BufferSource;
             interface A { undefined f(BufferSource bytes); undefined f(long value); };",
        )
        .unwrap();
        assert!(!partial.contains("buffer_source_for_overload("));
        assert!(partial.contains("to_buffer_source("));
    }

    #[test]
    fn all_typed_array_kinds_use_one_test() {
        let types = crate::syntax::TYPED_ARRAY_TYPES.join(" or ");
        let output = emit(&format!(
            "typedef (DataView or {types}) ArrayBufferView;
             interface A {{ undefined f(ArrayBufferView view); undefined f(DOMString label); }};"
        ))
        .unwrap();
        assert_eq!(output.matches("is::<libjs_rust::api::TypedArrayBase>()").count(), 1);
        assert!(!output.contains("TypedArrayKind::"));
        assert_eq!(output.matches("invoke(0)").count(), 1);
    }

    #[test]
    fn keeps_an_interface_check_only_when_another_object_match_can_win() {
        let output = emit(
            "[ImplementedIn=Rust] interface Widget {};
             typedef (Widget or DOMString) Input;
             interface A { undefined f(Input value); undefined f(boolean flag); };",
        )
        .unwrap();
        assert!(!output.contains("is_wrapper_of"));
        assert_eq!(output.matches("invoke(0)").count(), 1);

        let output = emit(
            "[ImplementedIn=Rust] interface Widget {};
             typedef (Widget or DOMString) Input;
             dictionary Options { required long id; };
             interface A { undefined f(Input value); undefined f(Options options); };",
        )
        .unwrap();
        assert!(output.find("is_wrapper_of").unwrap() < output.find("v.is_nullish()").unwrap());
    }

    #[test]
    fn excludes_the_object_test_when_it_would_choose_the_fallback() {
        let output = emit(
            "typedef (object or DOMString) AlgorithmIdentifier;
             interface A {
                 undefined f(optional unsigned long? length = null);
                 undefined f(AlgorithmIdentifier algorithm);
             };",
        )
        .unwrap();
        assert!(output.contains("if v.is_nullish() || v.is_number() {"));
        assert!(!output.contains("v.is_object()"));
        assert!(!output.contains("match callable"));
        assert!(!output.contains("break 'resolve"));
        let (length, algorithm) = output.split_once("} else {").unwrap();
        assert!(length.contains("let idl_length = "));
        assert!(algorithm.contains("let idl_algorithm = "));
    }

    #[test]
    fn checks_optional_before_nullable_then_object() {
        let output = emit(
            "dictionary Options { required long id; };
             interface A { undefined f(optional DOMString text); undefined f(Options options); };",
        )
        .unwrap();
        assert!(output.contains("if v.is_null() || v.is_object() {"));
        assert!(output.contains("let idl_text = if v.is_undefined()"));
        assert!(!output.contains("if v.is_nullish()"));
    }

    #[test]
    fn dictionary_union_matches_null_before_string_fallback() {
        let output = emit(
            "dictionary Options { required long id; };
             typedef (Options or long) Input;
             interface A { undefined f(DOMString text); undefined f(Input input); };",
        )
        .unwrap();
        assert!(output.contains("if v.is_nullish() || v.is_object() || v.is_number() {"));
        assert_eq!(output.matches("invoke(1)").count(), 1);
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
            let callable = output.find("if v.is_function() {").unwrap();
            let plain_object = output.find("v.is_object() {").unwrap();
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
        assert!(excess.contains("if v.is_number() {"));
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
