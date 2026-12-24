/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::resolve::Model;
use crate::syntax::{
    Argument, ArgumentKind, DeclarationKind, ExtendedAttributes, InterfaceKind, Type, TypeKind, TypeName,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Optionality {
    Required,
    Optional,
    Variadic,
}

#[derive(Debug)]
pub struct EffectiveOverloadItem<'a> {
    pub callable: usize,
    pub types: Vec<&'a Type>,
    pub optionality_values: Vec<Optionality>,
}

// https://webidl.spec.whatwg.org/#compute-the-effective-overload-set
pub fn compute_the_effective_overload_set<'a>(
    f: impl Iterator<Item = &'a [Argument]> + Clone,
    n: usize,
) -> Vec<EffectiveOverloadItem<'a>> {
    // 1. Let S be an ordered set.
    let mut s = Vec::new();

    // 2. Let F be an ordered set with items as follows, according to the kind of effective overload set:
    // NB: The caller groups the declarations by kind and identifier.

    // 3. Let maxarg be the maximum number of arguments the operations, legacy factory functions, or callback functions
    //    in F are declared to take. For variadic operations and legacy factory functions, the argument on which the
    //    ellipsis appears counts as a single argument.
    // Note: So undefined f(long x, long... y); is considered to be declared to take two arguments.
    let maxarg = f
        .clone()
        .map(|arguments| arguments.len())
        .max()
        .expect("non-empty overload group");

    // 4. Let max be max(maxarg, N).
    let max = maxarg.max(n);

    // 5. For each operation or extended attribute X in F:
    for (x, operation) in f.enumerate() {
        //     1. Let arguments be the list of arguments X is declared to take.
        let arguments = operation;

        //     2. Let n be the size of arguments.
        let n = arguments.len();

        //     3. Let types be a type list.
        let mut types = Vec::with_capacity(n);

        //     4. Let optionalityValues be an optionality list.
        let mut optionality_values = Vec::with_capacity(n);

        //     5. For each argument in arguments:
        for argument in arguments {
            //         1. Append the type of argument to types.
            types.push(&argument.idl_type);

            //         2. Append "variadic" to optionalityValues if argument is a final, variadic argument, "optional" if
            //            argument is optional, and "required" otherwise.
            optionality_values.push(match argument.kind {
                ArgumentKind::Variadic => Optionality::Variadic,
                ArgumentKind::Optional { .. } => Optionality::Optional,
                ArgumentKind::Required => Optionality::Required,
            });
        }

        //     6. Append the tuple (X, types, optionalityValues) to S.
        s.push(EffectiveOverloadItem {
            callable: x,
            types: types.clone(),
            optionality_values: optionality_values.clone(),
        });

        //     7. If X is declared to be variadic, then:
        if arguments.last().is_some_and(Argument::is_variadic) {
            //         1. For each i in the range n to max, exclusive:
            for i in n..max {
                //             1. Let t be a type list.
                let mut t = Vec::with_capacity(i + 1);

                //             2. Let o be an optionality list.
                let mut o = Vec::with_capacity(i + 1);

                //             3. For each j in the range 0 to n, exclusive:
                for j in 0..n {
                    //                 1. Append types[j] to t.
                    t.push(types[j]);

                    //                 2. Append optionalityValues[j] to o.
                    o.push(optionality_values[j]);
                }

                //             4. For each j in the range n to i, inclusive:
                for _j in n..=i {
                    //                 1. Append types[n − 1] to t.
                    t.push(types[n - 1]);

                    //                 2. Append "variadic" to o.
                    o.push(Optionality::Variadic);
                }

                //             5. Append the tuple (X, t, o) to S.
                s.push(EffectiveOverloadItem {
                    callable: x,
                    types: t,
                    optionality_values: o,
                });
            }
        }

        //     8. Let i be n − 1.
        let mut i = n.checked_sub(1);

        //     9. While i ≥ 0:
        while let Some(index) = i {
            //         1. If arguments[i] is not optional (i.e., it is not marked as "optional" and is not a final, variadic
            //            argument), then break.
            if arguments[index].kind == ArgumentKind::Required {
                break;
            }

            //         2. Let t be a type list.
            let mut t = Vec::with_capacity(index);

            //         3. Let o be an optionality list.
            let mut o = Vec::with_capacity(index);

            //         4. For each j in the range 0 to i, exclusive:
            for j in 0..index {
                //             1. Append types[j] to t.
                t.push(types[j]);

                //             2. Append optionalityValues[j] to o.
                o.push(optionality_values[j]);
            }

            //         5. Append the tuple (X, t, o) to S.
            //         Note: if i is 0, this means to add to S the tuple (X, « », « »); (where "« »" represents an empty list).
            s.push(EffectiveOverloadItem {
                callable: x,
                types: t,
                optionality_values: o,
            });

            //         6. Set i to i − 1.
            i = index.checked_sub(1);
        }
    }

    // 6. Return S.
    s
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Category<'a> {
    Undefined,
    Boolean,
    Numeric,
    BigInt,
    String,
    Object,
    Symbol,
    InterfaceLike(&'a str),
    CallbackFunction(&'a ExtendedAttributes),
    DictionaryLike,
    AsyncSequence,
    SequenceLike,
}

pub(crate) fn category<'a>(model: &'a Model<'_>, idl_type: &'a Type) -> Option<Category<'a>> {
    use Category::*;

    use TypeKind::Named;
    Some(match &idl_type.kind {
        TypeKind::Record(_) => DictionaryLike,
        TypeKind::Sequence(_) | TypeKind::FrozenArray(_) => SequenceLike,
        TypeKind::AsyncSequence(_) => AsyncSequence,
        Named(name) if name.is_numeric() => Numeric,
        Named(name) if name.is_string() => String,
        Named(TypeName::Undefined) => Undefined,
        Named(TypeName::Boolean) => Boolean,
        Named(TypeName::BigInt) => BigInt,
        Named(TypeName::Object) => Object,
        Named(TypeName::Symbol) => Symbol,
        Named(
            name @ (TypeName::ArrayBuffer | TypeName::SharedArrayBuffer | TypeName::DataView | TypeName::TypedArray(_)),
        ) => InterfaceLike(name.as_str()),
        Named(TypeName::Identifier(name)) if name == "WindowProxy" => InterfaceLike(name),
        Named(TypeName::Identifier(name)) => {
            let declaration = model.definitions.get(name.as_str())?.declaration;
            match declaration.kind {
                DeclarationKind::Enumeration(_) => String,
                DeclarationKind::Interface {
                    kind: InterfaceKind::Interface,
                    ..
                } => InterfaceLike(name),
                DeclarationKind::Dictionary { .. }
                | DeclarationKind::Interface {
                    kind: InterfaceKind::CallbackInterface,
                    ..
                } => DictionaryLike,
                DeclarationKind::Callback { .. } => CallbackFunction(&declaration.extended_attributes),
                _ => return None,
            }
        }
        _ => return None,
    })
}

// https://webidl.spec.whatwg.org/#dfn-includes-a-nullable-type
pub(crate) fn includes_a_nullable_type(idl_type: &Type) -> bool {
    idl_type.nullable
        || matches!(&idl_type.kind, TypeKind::Union(members) if members.iter().any(includes_a_nullable_type))
}

// https://webidl.spec.whatwg.org/#dfn-includes-undefined
pub(crate) fn includes_undefined(idl_type: &Type) -> bool {
    idl_type.is(TypeName::Undefined)
        || matches!(&idl_type.kind, TypeKind::Union(members) if members.iter().any(includes_undefined))
}

pub(crate) fn includes_a_dictionary_type(model: &Model<'_>, idl_type: &Type) -> bool {
    match &idl_type.kind {
        TypeKind::Named(name) => model.dictionaries.contains_key(name.as_str()),
        TypeKind::Union(members) => members.iter().any(|member| includes_a_dictionary_type(model, member)),
        _ => false,
    }
}

// https://webidl.spec.whatwg.org/#dfn-distinguishable
pub fn distinguishable(model: &Model<'_>, a: &Type, b: &Type) -> bool {
    use Category::*;

    // 1. If one type includes a nullable type and the other type either includes a nullable type, is a union type with
    //    flattened member types including a dictionary type, or is a dictionary type, return false.
    if includes_a_nullable_type(a) && (includes_a_nullable_type(b) || includes_a_dictionary_type(model, b))
        || includes_a_nullable_type(b) && includes_a_dictionary_type(model, a)
    {
        return false;
    }

    // 2. If both types are either a union type or nullable union type, return true if each member type of the one is
    //    distinguishable with each member type of the other, or false otherwise.
    if let (TypeKind::Union(left), TypeKind::Union(right)) = (&a.kind, &b.kind) {
        return left.iter().all(|x| right.iter().all(|y| distinguishable(model, x, y)));
    }

    // 3. If one type is a union type or nullable union type, return true if each member type of the union type is
    //    distinguishable with the non-union type, or false otherwise.
    if let TypeKind::Union(members) = &a.kind {
        return members.iter().all(|member| distinguishable(model, member, b));
    }
    if let TypeKind::Union(members) = &b.kind {
        return members.iter().all(|member| distinguishable(model, member, a));
    }

    // 4. Consider the two "innermost" types derived by taking each type’s inner type if it is an annotated type, and
    //    then taking its inner type inner type if the result is a nullable type. If these two innermost types appear
    //    or are in categories appearing in the following table and there is a “●” mark in the corresponding entry or
    //    there is a letter in the corresponding entry and the designated additional requirement below the table is
    //    satisfied, then return true. Otherwise return false.
    let (Some(left), Some(right)) = (category(model, a), category(model, b)) else {
        return false;
    };
    match (left, right) {
        //     a. The two identified interface-like types are not the same, and no single platform object implements both
        //        interface-like types.
        (InterfaceLike(x), InterfaceLike(y)) => {
            x != y
                && !model
                    .descendants
                    .get(x)
                    .is_some_and(|descendants| descendants.contains(&y))
                && !model
                    .descendants
                    .get(y)
                    .is_some_and(|descendants| descendants.contains(&x))
        }
        //     b. The types are distinguishable, but there is a separate restriction on their use in overloading below.
        //        Please also note the advice about using unions of these types.
        (Numeric, BigInt) | (BigInt, Numeric) => true,
        //     c. A callback function that does not have [LegacyTreatNonObjectAsNull] extended attribute is distinguishable
        //        from a type in the dictionary-like category.
        //     Note: For example, when converting an ECMAScript value to union type which includes a callback function and
        //           a dictionary-like type, if the value is callable, then it is converted to a callback function.
        //           Otherwise, it is converted to a dictionary-like type.
        (CallbackFunction(attributes), DictionaryLike) | (DictionaryLike, CallbackFunction(attributes)) => {
            !attributes.contains("LegacyTreatNonObjectAsNull")
        }
        //     d. The types are distinguishable, but when converting from an ECMAScript value, a string object is never
        //        converted to an async sequence type (even if it has a %Symbol.iterator% method), if a string type is also
        //        in the overload set or union.
        (String, AsyncSequence) | (AsyncSequence, String) => true,

        (Undefined, DictionaryLike)
        | (DictionaryLike, Undefined)
        | (Object, InterfaceLike(_) | CallbackFunction(_) | DictionaryLike | AsyncSequence | SequenceLike)
        | (InterfaceLike(_) | CallbackFunction(_) | DictionaryLike | AsyncSequence | SequenceLike, Object)
        | (CallbackFunction(_), CallbackFunction(_))
        | (AsyncSequence, SequenceLike)
        | (SequenceLike, AsyncSequence) => false,
        _ => left != right,
    }
}

pub(crate) fn same_type(a: &Type, b: &Type) -> bool {
    let left_attributes = &a.extended_attributes.0;
    let right_attributes = &b.extended_attributes.0;
    if a.nullable != b.nullable
        || left_attributes.len() != right_attributes.len()
        || !left_attributes
            .iter()
            .zip(right_attributes)
            .all(|(x, y)| x.name == y.name && x.value == y.value)
    {
        return false;
    }
    if let (TypeKind::Named(x), TypeKind::Named(y)) = (&a.kind, &b.kind) {
        return x == y;
    }
    let left = a.kind.children();
    let right = b.kind.children();
    std::mem::discriminant(&a.kind) == std::mem::discriminant(&b.kind)
        && left.len() == right.len()
        && left.iter().zip(right).all(|(x, y)| same_type(x, y))
}

#[derive(Debug, Default)]
pub(crate) struct OverloadGroup {
    pub indices: Vec<usize>,
    pub by_arity: Vec<Arity>,
}

#[derive(Debug, Default)]
pub(crate) struct Arity {
    pub callables: Vec<usize>,
    pub distinguishing_index: Option<usize>,
    pub distinguishing_types: Vec<Type>,
}

pub(crate) fn resolve_overloads<'a>(
    model: &Model<'_>,
    parameters: impl Iterator<Item = &'a [Argument]> + Clone,
) -> Result<Vec<Arity>, String> {
    // NB: One argument beyond the longest fixed signature leaves only variadic candidates.
    let first_variadic_only_arity = parameters
        .clone()
        .filter(|arguments| !arguments.last().is_some_and(Argument::is_variadic))
        .map(|arguments| arguments.len() + 1)
        .max()
        .unwrap_or(0);
    let s = compute_the_effective_overload_set(parameters, first_variadic_only_arity);
    let maxarg = s.iter().map(|item| item.types.len()).max().unwrap();
    let mut groups = vec![Vec::new(); maxarg + 1];
    for entry in &s {
        groups[entry.types.len()].push(entry);
    }
    groups
        .into_iter()
        .enumerate()
        .map(|(size, entries)| {
            validate_overloads(model, &entries).map_err(|error| format!("with {size} arguments: {error}"))
        })
        .collect()
}

// https://webidl.spec.whatwg.org/#dfn-distinguishing-argument-index
fn distinguishing_argument_index(
    model: &Model<'_>,
    items: &[&EffectiveOverloadItem<'_>],
) -> Result<Option<(usize, Vec<Type>)>, String> {
    // If there is more than one item in an effective overload set that has a given type list size, then for those
    // items there must be an index i such that for each pair of items the types at index i are distinguishable. The
    // lowest such index is termed the distinguishing argument index for the items of the effective overload set with
    // the given type list size.
    if items.len() <= 1 {
        return Ok(None);
    }
    let type_list_size = items[0].types.len();
    for i in 0..type_list_size {
        let types: Vec<_> = items.iter().map(|item| model.resolve_type(item.types[i])).collect();
        if types
            .iter()
            .enumerate()
            .all(|(index, a)| types[index + 1..].iter().all(|b| distinguishable(model, a, b)))
        {
            return Ok(Some((i, types)));
        }
    }
    Err(format!(
        "no distinguishing argument index for {type_list_size} arguments"
    ))
}

// https://webidl.spec.whatwg.org/#dfn-distinguishing-argument-index
fn validate_overloads(model: &Model<'_>, items: &[&EffectiveOverloadItem<'_>]) -> Result<Arity, String> {
    let callables = items.iter().map(|item| item.callable).collect();
    let Some((i, types)) = distinguishing_argument_index(model, items)? else {
        return Ok(Arity {
            callables,
            ..Default::default()
        });
    };

    // An effective overload set must not contain more than one item with the same type list size, where one item has a
    // bigint argument at the distinguishing argument index and another has a numeric type argument at the
    // distinguishing argument index.
    if types
        .iter()
        .any(|idl_type| category(model, idl_type) == Some(Category::BigInt))
        && types
            .iter()
            .any(|idl_type| category(model, idl_type) == Some(Category::Numeric))
    {
        return Err(format!("bigint and numeric overloads at argument index {i}"));
    }

    // In addition, for each index j, where j is less than the distinguishing argument index for a given type list
    // size, the types at index j in all of the items' type lists must be the same, and the optionality values at index
    // j in all of the items' optionality lists must be the same.
    for j in 0..i {
        let first = model.resolve_type(items[0].types[j]);
        for item in &items[1..] {
            if !same_type(&first, &model.resolve_type(item.types[j]))
                || items[0].optionality_values[j] != item.optionality_values[j]
            {
                return Err(format!(
                    "different types or optionality at argument index {j} before distinguishing argument index {i}"
                ));
            }
        }
    }
    Ok(Arity {
        callables,
        distinguishing_index: Some(i),
        distinguishing_types: types,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::Module;
    use crate::syntax::MemberKind;

    fn parse(source: &str) -> [Module; 1] {
        [Module::fixture("A.idl", source).unwrap()]
    }

    fn arguments<'a>(model: &Model<'a>) -> Vec<&'a [Argument]> {
        model.interfaces["A"]
            .members
            .iter()
            .map(|usage| {
                let MemberKind::Operation { arguments, .. } = &usage.member.kind else {
                    panic!("expected operation")
                };
                arguments.as_slice()
            })
            .collect()
    }

    fn of_size<'s, 'a>(s: &'s [EffectiveOverloadItem<'a>], size: usize) -> Vec<&'s EffectiveOverloadItem<'a>> {
        s.iter().filter(|item| item.types.len() == size).collect()
    }

    #[test]
    fn effective_overload_set_in_append_order() {
        use Optionality::*;

        let modules = parse(
            "interface Node {};
             interface Event {};
             interface A {
                 undefined f(DOMString a);
                 undefined f(Node a, DOMString b, double... c);
                 undefined f();
                 undefined f(Event a, DOMString b, optional DOMString c, double... d);
             };",
        );
        let model = Model::resolve(&modules).unwrap();
        let f = arguments(&model);
        let s = compute_the_effective_overload_set(f.iter().copied(), 4);
        let items: Vec<_> = s
            .iter()
            .map(|item| (item.callable, item.optionality_values.as_slice()))
            .collect();
        assert_eq!(
            items,
            [
                (0, &[Required][..]),
                (1, &[Required, Required, Variadic]),
                (1, &[Required, Required, Variadic, Variadic]),
                (1, &[Required, Required]),
                (2, &[]),
                (3, &[Required, Required, Optional, Variadic]),
                (3, &[Required, Required, Optional]),
                (3, &[Required, Required]),
            ]
        );
        assert_eq!(
            s[2].types,
            [
                &f[1][0].idl_type,
                &f[1][1].idl_type,
                &f[1][2].idl_type,
                &f[1][2].idl_type
            ]
        );
        for size in 0..=4 {
            let expected = if size < 2 { None } else { Some(0) };
            assert_eq!(
                distinguishing_argument_index(&model, &of_size(&s, size)).map(|d| d.map(|(i, _)| i)),
                Ok(expected)
            );
        }
    }

    #[test]
    fn variadic_arguments_expand_to_the_larger_of_declared_and_supplied_arity() {
        let modules = parse("interface A { undefined f(double... a); undefined f(DOMString a, long b); };");
        let model = Model::resolve(&modules).unwrap();
        let f = arguments(&model);
        for (n, sizes) in [(0, vec![1, 2, 0, 2]), (4, vec![1, 2, 3, 4, 0, 2])] {
            let s = compute_the_effective_overload_set(f.iter().copied(), n);
            assert_eq!(s.iter().map(|item| item.types.len()).collect::<Vec<_>>(), sizes);
        }
    }

    #[test]
    fn distinguishability_is_symmetric() {
        let declarations = r#"
            interface Parent {};
            interface Child : Parent {};
            interface Grandchild : Child {};
            interface Sibling : Parent {};
            dictionary D { required long id; };
            enum E { "value" };
            callback interface Handler { undefined call(); };
            callback Callback = undefined();
            [LegacyTreatNonObjectAsNull] callback LegacyCallback = undefined();
            typedef DOMString Label;
            typedef (D or long) Options;
            typedef (DOMString or boolean?) Value;
        "#;
        for (left, right, result) in [
            ("long?", "D", false),
            ("Value", "(Options or Child)", false),
            ("Value", "(double or Grandchild?)", false),
            ("Value", "(long or Child)", true),
            ("(boolean or E)", "(USVString or double)", false),
            ("Parent", "Grandchild", false),
            ("Child", "Sibling", true),
            ("Uint8Array", "Float16Array", true),
            ("DataView", "DataView", false),
            ("WindowProxy", "Child", true),
            ("Callback", "D", true),
            ("LegacyCallback", "Handler", false),
            ("Handler", "Child", true),
            ("Handler", "record<DOMString, long>", false),
            ("undefined", "D", false),
            ("Promise<DOMString>", "boolean", false),
            ("sequence<long>", "FrozenArray<DOMString>", false),
            ("async_sequence<long>", "sequence<long>", false),
            ("async_sequence<long>", "ByteString", true),
            ("object", "Callback", false),
            ("long", "bigint", true),
            ("Label", "long", true),
            ("Label", "USVString", false),
        ] {
            let modules = parse(&format!(
                "{declarations} interface A {{ undefined f({left} a, {right} b); }};"
            ));
            let model = Model::resolve(&modules).unwrap();
            let pair = arguments(&model)[0];
            let (a, b) = (
                &model.resolve_type(&pair[0].idl_type),
                &model.resolve_type(&pair[1].idl_type),
            );
            assert_eq!(distinguishable(&model, a, b), result, "{left} and {right}");
            assert_eq!(distinguishable(&model, b, a), result, "{right} and {left}");
        }
    }

    #[test]
    fn prefix_equality_ignores_spans_and_resolves_typedefs() {
        let modules = parse(
            "typedef sequence<(long or DOMString)> Values;
             interface A {
                 undefined f(Values x, DOMString y);
                 undefined f(sequence<(long or DOMString)> x, long y);
             };",
        );
        let model = Model::resolve(&modules).unwrap();
        let s = compute_the_effective_overload_set(arguments(&model).into_iter(), 2);
        let types = validate_overloads(&model, &of_size(&s, 2))
            .unwrap()
            .distinguishing_types;
        assert!(types[0].is(TypeName::DomString));
        assert!(types[1].is(TypeName::Long));
    }

    #[test]
    fn prefix_optionality_does_not_change_the_distinguishing_index() {
        let modules = parse(
            "dictionary Options {};
             interface A {
                 undefined f(long input, DOMString baseURL);
                 undefined f(optional long input, optional Options options = {});
             };",
        );
        let model = Model::resolve(&modules).unwrap();
        let s = compute_the_effective_overload_set(arguments(&model).into_iter(), 2);
        assert_eq!(
            distinguishing_argument_index(&model, &of_size(&s, 2)).map(|d| d.map(|(i, _)| i)),
            Ok(Some(1))
        );
        assert!(
            validate_overloads(&model, &of_size(&s, 2))
                .unwrap_err()
                .contains("optionality")
        );
    }

    #[test]
    fn common_argument_annotations_can_come_from_typedefs() {
        let modules = parse(
            "typedef [Clamp] short Clamped;
             interface A {
                 undefined f(Clamped x, long y);
                 undefined f([Clamp] short x, DOMString y);
             };",
        );
        let model = Model::resolve(&modules).unwrap();
        let s = compute_the_effective_overload_set(arguments(&model).into_iter(), 2);
        validate_overloads(&model, &of_size(&s, 2)).unwrap();
    }

    #[test]
    fn invalid_overloads_are_diagnosed() {
        for (a, b, size, error) in [
            ("", "", 0, "no distinguishing argument index"),
            ("DOMString x", "USVString x", 1, "no distinguishing argument index"),
            ("long x", "bigint x", 1, "bigint and numeric"),
            ("long x, long y", "double x, DOMString y", 2, "different types"),
            (
                "[Clamp] short x, long y",
                "[EnforceRange] short x, DOMString y",
                2,
                "different types",
            ),
            (
                "[EnforceRange] short x, DOMString y",
                "[Clamp] short x, long y",
                2,
                "different types",
            ),
        ] {
            let modules = parse(&format!("interface A {{ undefined f({a}); undefined f({b}); }};"));
            let model = Model::resolve(&modules).unwrap();
            let s = compute_the_effective_overload_set(arguments(&model).into_iter(), size);
            assert!(
                validate_overloads(&model, &of_size(&s, size))
                    .unwrap_err()
                    .contains(error)
            );
        }
    }
}
