/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Arguments, Expr, Ident, Source, rust};
use crate::names::{enumeration_variant, local_name};
use crate::overloads::{includes_a_nullable_type, includes_undefined};
use crate::resolve::Model;
use crate::syntax::{Argument, DeclarationKind, ExtendedAttributes, MemberKind, Type, TypeKind};
use crate::types::{RustType, TypeMapper, UseSite};

pub(super) struct Conversion {
    pub(super) function: Expr,
    pub(super) arguments: Arguments,
}

pub(super) fn conversion(
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
    value: &Ident,
) -> Result<Conversion, String> {
    let has = |name| ty.extended_attributes.contains(name) || attributes.contains(name);
    let mut native = mapper.rust_type(ty, UseSite::Conversion)?;
    if ty.nullable
        && let RustType::Optional(inner) = native
    {
        native = *inner;
    }
    let name = match &ty.kind {
        TypeKind::Named(name) => name.as_str(),
        TypeKind::Union(_) => match native {
            RustType::Builtin(name) => name,
            _ => "union",
        },
        TypeKind::Parameterized { name, .. } => name.as_str(),
    };
    if has("LegacyNullToEmptyString") && (ty.nullable || name != "DOMString") {
        return Err(format!(
            "[LegacyNullToEmptyString] requires a non-nullable DOMString for {identifier}"
        ));
    }

    let mut args = vec![Expr::new("vm"), Expr::new(value.as_str())];
    let method = match name {
        "byte" | "octet" | "short" | "unsigned short" | "long" | "unsigned long" | "long long"
        | "unsigned long long" => {
            let suffix = match (has("Clamp"), has("EnforceRange")) {
                (false, false) => "",
                (true, false) => "_clamping",
                (false, true) => "_enforcing_range",
                _ => {
                    return Err(format!(
                        "unsupported integer conversion for {identifier} of type {name}"
                    ));
                }
            };
            format!("conversions::to_{}{suffix}", name.replace(' ', "_"))
        }
        _ if has("Clamp") || has("EnforceRange") => {
            return Err(format!("integer annotation on {identifier} of type {name}"));
        }
        "boolean" => {
            args.remove(0);
            "conversions::to_boolean".to_owned()
        }
        "float" | "double" => {
            args.push(Expr::new(format!("{identifier:?}")));
            format!("conversions::to_{name}")
        }
        "unrestricted float" => "conversions::to_unrestricted_float".to_owned(),
        "unrestricted double" => "conversions::to_unrestricted_double".to_owned(),
        "DOMString" if has("LegacyNullToEmptyString") => "conversions::to_dom_string_treating_null_as_empty".to_owned(),
        "DOMString" => "conversions::to_dom_string".to_owned(),
        "USVString" => "conversions::to_usv_string".to_owned(),
        "ByteString" => "conversions::to_byte_string".to_owned(),
        "any" => {
            args.remove(0);
            "libjs_rust::api::ThrowCompletionOr::<libjs_rust::api::Value>::Ok".to_owned()
        }
        "object" => "conversions::to_object".to_owned(),
        "bigint" => "<libjs_rust::api::Gc<libjs_rust::api::BigInt> as conversions::FromJs>::from_js".to_owned(),
        "Promise" => "conversions::to_promise".to_owned(),
        "async_sequence" => {
            let TypeKind::Parameterized { parameters, .. } = &ty.kind else {
                return Err(format!("expected parameters for {name}"));
            };
            args.push(async_sequence_converter(mapper, &parameters[0], identifier)?);
            "crate::bindings::async_sequence::AsyncSequence::from_js".to_owned()
        }
        "sequence" | "FrozenArray" | "record" => {
            let TypeKind::Parameterized { parameters, .. } = &ty.kind else {
                return Err(format!("expected parameters for {name}"));
            };
            args.push(Expr::new(if parameters.iter().any(|ty| mapper.holds_cells(ty)) {
                "libjs_rust::api::MarkedVec::new(vm)"
            } else {
                "Vec::new()"
            }));
            for (index, parameter) in parameters.iter().enumerate() {
                let local = if name == "record" && index == 0 { "key" } else { "value" };
                args.push(converter(
                    mapper,
                    parameter,
                    identifier,
                    local,
                    mapper.brands(ty),
                    false,
                )?);
            }
            match name {
                "record" => "conversions::record_from_js",
                "FrozenArray" => "conversions::frozen_array_from_js",
                _ => "conversions::sequence_from_js",
            }
            .to_owned()
        }
        _ if matches!(
            name,
            "ArrayBuffer" | "SharedArrayBuffer" | "BufferSource" | "ArrayBufferView" | "DataView"
        ) || crate::syntax::TYPED_ARRAY_TYPES.contains(&name) =>
        {
            let allow_shared = has("AllowShared");
            let allow_resizable = has("AllowResizable");
            let method = match name {
                "ArrayBuffer" if allow_shared => {
                    return Err(format!("unsupported [AllowShared] ArrayBuffer for {identifier}"));
                }
                "ArrayBuffer" => "to_array_buffer",
                "SharedArrayBuffer" => "to_shared_array_buffer",
                "BufferSource" => "to_buffer_source",
                "ArrayBufferView" => "to_array_buffer_view",
                "DataView" => "to_data_view",
                _ => {
                    args.push(Expr::new(format!("libjs_rust::api::TypedArrayKind::{name}")));
                    args.push(Expr::new(format!("{name:?}")));
                    "to_typed_array"
                }
            };
            let mut arguments = Arguments::new(args);
            arguments.push_struct(
                Expr::new("&conversions::BufferSourceRules"),
                [
                    (Ident::new("allow_shared"), Expr::new(allow_shared.to_string())),
                    (Ident::new("allow_resizable"), Expr::new(allow_resizable.to_string())),
                ],
            );
            return Ok(Conversion {
                function: Expr::new(format!("conversions::{method}")),
                arguments,
            });
        }
        _ => match native {
            RustType::Definition { path, borrows_vm } => {
                if name == "union" && (has("AllowShared") || has("AllowResizable")) {
                    return Err(format!(
                        "buffer annotations must be on the union members of {identifier}"
                    ));
                }
                if name == "union" && mapper.classify_union(ty)?.requires_identifier() {
                    args.push(Expr::new(format!("{identifier:?}")));
                    format!("{path}::from_js_with_identifier")
                } else if borrows_vm {
                    format!("{path}::from_js")
                } else {
                    format!("<{path} as conversions::FromJs>::from_js")
                }
            }
            RustType::Builtin(callback @ ("CallbackFunction" | "PromiseCallbackFunction" | "CallbackInterface")) => {
                format!("crate::bindings::callback::{callback}::from_js")
            }
            RustType::TypedCallback { interface, .. } => {
                let (callback, return_type) = if interface {
                    let (operation, return_type) = mapper.model.interfaces[name]
                        .members
                        .iter()
                        .find_map(|usage| {
                            if let MemberKind::Operation {
                                name: Some(name),
                                return_type,
                                ..
                            } = &usage.member.kind
                            {
                                Some((name, return_type))
                            } else {
                                None
                            }
                        })
                        .ok_or_else(|| format!("{name} has no named callback operation"))?;
                    args.push(Expr::new(format!("{operation:?}")));
                    ("TypedCallbackInterface", return_type)
                } else {
                    let DeclarationKind::Callback { return_type, .. } =
                        &mapper.model.definitions[name].declaration.kind
                    else {
                        return Err(format!("{name} is not a callback"));
                    };
                    ("TypedCallbackFunction", return_type)
                };
                args.push(converter(
                    mapper,
                    &mapper.model.resolve_type(return_type),
                    identifier,
                    "value",
                    false,
                    true,
                )?);
                format!("crate::bindings::callback::{callback}::from_js")
            }
            RustType::Exact(path) => format!("crate::bindings::interface::to_interface::<{path}>"),
            RustType::Polymorphic(path) => format!("<{path} as conversions::FromJs>::from_js"),
            _ => return Err(format!("unsupported conversion for {identifier} of type {name}")),
        },
    };
    Ok(Conversion {
        function: Expr::new(method),
        arguments: Arguments::new(args),
    })
}

fn uses_from_js(mapper: &TypeMapper<'_, '_>, ty: &Type) -> bool {
    if !ty.extended_attributes.0.is_empty() {
        return false;
    }
    match &ty.kind {
        TypeKind::Named(name) => {
            ty.is_named("DOMString")
                || ty.is_named("USVString")
                || ty.is_named("ByteString")
                || ty.is_named("bigint")
                || mapper.model.definitions.get(name.as_str()).is_some_and(|definition| {
                    matches!(definition.declaration.kind, DeclarationKind::Enumeration(_))
                        || mapper.model.dictionaries.contains_key(name.as_str()) && !mapper.dictionary_borrows_vm(name)
                })
        }
        TypeKind::Parameterized { name, parameters } if name == "sequence" => {
            matches!(parameters.as_slice(), [element] if !mapper.holds_cells(element) && uses_from_js(mapper, element))
        }
        _ => false,
    }
}

pub(super) fn converted_value(
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
    name: &str,
    stored: bool,
) -> Result<Expr, String> {
    if matches!(ty.kind, TypeKind::Union(_))
        && ty.member_or_undefined().is_none()
        && !ty.nullable
        && (attributes.contains("LegacyNullToEmptyString")
            || ty.extended_attributes.contains("LegacyNullToEmptyString"))
    {
        let members = mapper.classify_union(ty)?;
        if members.dictionary.is_none()
            && let Some(string) = members.string.filter(|member| member.is_named("DOMString"))
        {
            let path = mapper.union_path(ty)?;
            let variant = mapper.union_variant(&string)?;
            let mut ty = ty.clone();
            let mut attributes = attributes.clone();
            for list in [&mut ty.extended_attributes, &mut attributes] {
                list.0.retain(|attribute| attribute.name != "LegacyNullToEmptyString");
            }
            let conversion = converted_value(mapper, &ty, &attributes, identifier, name, stored)?;
            // 1. If V is null and the conversion is to an IDL type associated with the [LegacyNullToEmptyString]
            //    extended attribute, then return the DOMString value that represents the empty string.
            return Ok(Expr::new(format!(
                "if {name}.is_null() {{ Ok({path}::{variant}(ak::Utf16String::default())) }} else {{ {conversion} }}"
            )));
        }
    }
    if (ty.nullable || matches!(&ty.kind, TypeKind::Parameterized { name, .. } if name == "sequence"))
        && attributes.0.is_empty()
        && uses_from_js(mapper, ty)
    {
        return Ok(Expr::new(format!("conversions::FromJs::from_js(vm, {name})")));
    }
    let unannotated = attributes.0.is_empty() && ty.extended_attributes.0.is_empty();
    if let Some(other) = ty.member_or_undefined()
        && unannotated
        && uses_from_js(mapper, other)
    {
        let unwrap = if ty.nullable {
            "|value: Option<_>| value.map(|conversions::MaybeUndefined(value)| value)"
        } else {
            "|conversions::MaybeUndefined(value)| value"
        };
        return Ok(Expr::new(format!(
            "conversions::FromJs::from_js(vm, {name}).map({unwrap})"
        )));
    }
    let mut expression = if let Some(other) = ty.member_or_undefined() {
        let conversion = converted_value(mapper, other, attributes, identifier, name, false)?;
        // 1. If the union type includes undefined and V is undefined, then return the unique undefined value.
        format!("if {name}.is_undefined() {{ Ok(None) }} else {{ {conversion}.map(Some) }}")
    } else if let TypeKind::Parameterized { name: kind, parameters } = &ty.kind
        && kind == "record"
        && unannotated
        && !mapper.holds_cells(ty)
        && parameters.iter().all(|parameter| uses_from_js(mapper, parameter))
    {
        format!("conversions::FromJs::from_js(vm, {name}).map(|conversions::Record(entries)| entries)")
    } else {
        let Conversion { function, arguments } = conversion(mapper, ty, attributes, identifier, &Ident::new(name))?;
        format!("{function}{}", arguments.inline())
    };
    if stored && ty.is_named("any") {
        expression.push_str(".map(crate::bindings::world::StoredValue::from)");
    } else if stored && ty.is_named("object") {
        expression.push_str(
            ".map(|object| crate::bindings::world::StoredValue::from(libjs_rust::api::Value::from_object(object)))",
        );
    } else if stored && matches!(&ty.kind, TypeKind::Parameterized {name,..} if name == "Promise") {
        expression.push_str(".map(crate::bindings::world::StoredPromise::from)");
    }
    if ty.nullable {
        let includes_undefined = includes_undefined(ty);
        expression = format!("conversions::nullable_from_js({name}, {includes_undefined}, || {expression})");
    }
    Ok(Expr::new(expression))
}

pub(super) fn async_sequence_converter(
    mapper: &TypeMapper<'_, '_>,
    element: &Type,
    identifier: &str,
) -> Result<Expr, String> {
    let element = mapper.model.resolve_type(element);
    let native = super::Type::new(mapper.rust_type(&element, UseSite::DictionaryMember)?.local_type());
    let conversion = converted_value(
        mapper,
        &element,
        &ExtendedAttributes::default(),
        identifier,
        "value",
        true,
    )?;
    let result = if element.is_frozen_array() {
        rust!("element.to_js(cx)")
    } else {
        super::declarations::to_js(mapper, &element, &Expr::new("element"))?
    };
    let vm = if element.is_named("boolean") || element.is_named("any") {
        Source::default()
    } else {
        rust!("let vm = cx.vm();")
    };
    // NB: The element's roots belong to this iteration.
    let callback = rust! {r#"
        |cx, value| {
            $vm
            let value = value.raw();
            let element: $native = ($conversion)?;
            let result = {
                $result
            }?;
            Ok(crate::bindings::world::ToWorldValue::to_world_value(result, cx))
        }
    "#};
    Ok(Expr::new(
        callback.as_str().lines().map(str::trim).collect::<Vec<_>>().join(" "),
    ))
}

pub(super) fn converter(
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    identifier: &str,
    name: &str,
    stored: bool,
    callback: bool,
) -> Result<Expr, String> {
    if let TypeKind::Named(dictionary) = &ty.kind
        && mapper.model.dictionaries.contains_key(dictionary.as_str())
        && mapper.dictionary_borrows_vm(dictionary)
    {
        return Err(format!(
            "cannot use dictionary {dictionary} containing rooted collections as an element in {identifier}"
        ));
    }
    if matches!(&ty.kind, TypeKind::Parameterized { name, .. } if matches!(name.as_str(), "sequence" | "record"))
        && mapper.holds_cells(ty)
        && !stored
    {
        return Err(format!("nested collection of cells in {identifier}"));
    }
    let expression = converted_value(mapper, ty, &ExtendedAttributes::default(), identifier, name, stored)?;
    let vm = if !callback {
        ""
    } else if ty.is_named("boolean") {
        "_vm, "
    } else {
        "vm, "
    };
    Ok(Expr::new(format!("|{vm}{name}| {expression}")))
}

pub(crate) fn default_value(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    literal: &str,
) -> Result<Expr, String> {
    let ty = &model.resolve_type(ty);
    if ty.nullable {
        if literal == "null" {
            return Ok(Expr::new("None"));
        }
        let mut inner = ty.clone();
        inner.nullable = false;
        let value = default_value(model, mapper, &inner, literal)?;
        return Ok(Expr::new(format!("Some({value})")));
    }
    let native = mapper.rust_type(ty, UseSite::Argument)?;
    let string = literal.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
    let invalid = || format!("unsupported default {literal} for {native}");
    let expression = match &ty.kind {
        TypeKind::Named(name) => match name.as_str() {
            "DOMString" | "USVString" | "ByteString" => {
                let text = string.filter(|s| s.is_ascii()).ok_or_else(invalid)?;
                match name.as_str() {
                    "USVString" => format!("conversions::UsvString::from_ascii(b{text:?})"),
                    "ByteString" => format!("conversions::ByteString::from_bytes(b{text:?})"),
                    _ => format!("ak::Utf16String::from_ascii(b{text:?})"),
                }
            }
            "boolean" if matches!(literal, "true" | "false") => literal.to_owned(),
            "any" if matches!(literal, "null" | "undefined") => {
                format!("libjs_rust::api::Value::{}", literal.to_ascii_uppercase())
            }
            "byte" | "octet" | "short" | "unsigned short" | "long" | "unsigned long" | "long long"
            | "unsigned long long" => {
                let value = crate::integer::integer_value(name, literal)?;
                format!("{value}_{native}")
            }
            "float" | "unrestricted float" | "double" | "unrestricted double" => {
                let digits = literal.strip_prefix('-').unwrap_or(literal);
                if digits.starts_with("0x")
                    || digits.starts_with("0X")
                    || (digits.starts_with('0') && digits.len() > 1 && !digits.contains(['.', 'E', 'e']))
                {
                    let value = crate::integer::integer_token_value(literal)?;
                    return Ok(Expr::new(format!("{value}.0_{native}")));
                }
                let value = literal.parse::<f64>().map_err(|_| invalid())?;
                if !value.is_finite() {
                    return Err(invalid());
                }
                format!("{value:?}_{native}")
            }
            _ => {
                let RustType::Definition { path, borrows_vm } = &native else {
                    return Err(invalid());
                };
                match &model.definitions[name.as_str()].declaration.kind {
                    DeclarationKind::Dictionary { .. } if literal == "{}" => {
                        let mut current = Some(name.as_str());
                        while let Some(name) = current {
                            let dictionary = &model.dictionaries[name];
                            if dictionary.members.iter().any(|(_, field)| field.required) {
                                return Err(format!("{name} has required members and cannot default to {{}}"));
                            }
                            current = dictionary.parent;
                        }
                        if *borrows_vm {
                            format!("{path}::empty(vm)")
                        } else {
                            format!("<{path} as conversions::EmptyDictionary>::empty()")
                        }
                    }
                    DeclarationKind::Enumeration(values) => {
                        let value = string
                            .filter(|value| values.iter().any(|variant| variant == value))
                            .ok_or_else(invalid)?;
                        format!("{path}::{}", enumeration_variant(value)?)
                    }
                    _ => return Err(invalid()),
                }
            }
        },
        TypeKind::Parameterized { name, .. } if name == "sequence" && literal == "[]" => {
            if native.borrows_vm() {
                "libjs_rust::api::MarkedVec::new(vm)".to_owned()
            } else {
                "Vec::new()".to_owned()
            }
        }
        TypeKind::Union(_) => {
            if let Some(other) = ty.member_or_undefined() {
                if literal == "undefined" {
                    return Ok(Expr::new("None"));
                }
                let value = default_value(model, mapper, other, literal)?;
                return Ok(Expr::new(format!("Some({value})")));
            }
            let RustType::Definition { path, .. } = &native else {
                return Err(invalid());
            };
            if literal == "undefined" && includes_undefined(ty) {
                return Ok(Expr::new(format!("{path}::Undefined")));
            }
            if literal == "null" && includes_a_nullable_type(ty) {
                return Ok(Expr::new(format!("{path}::Null")));
            }
            let mut candidates = Vec::new();
            for member in mapper.union_members(ty) {
                if let Ok(value) = default_value(model, mapper, &member, literal) {
                    let variant = mapper.union_variant(&member)?;
                    candidates.push(format!("{path}::{variant}({value})"));
                }
            }
            if candidates.len() != 1 {
                return Err(invalid());
            }
            candidates.pop().unwrap()
        }
        _ => return Err(invalid()),
    };
    Ok(Expr::new(expression))
}

pub fn setter_value(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
) -> Result<Source, String> {
    let mut ty = model.resolve_type(ty);
    // NB: The implementation owns the cached frozen array and accepts its elements.
    if attributes.contains("ReturnsJSValue")
        && ty.is_frozen_array_of_objects()
        && let TypeKind::Parameterized { name, .. } = &mut ty.kind
    {
        *name = "sequence".to_owned();
    }
    if ty.is_named("any") {
        return Ok(rust!("let idl_value = v;"));
    }
    if let TypeKind::Named(name) = &ty.kind
        && let Some(definition) = model.definitions.get(name.as_str())
        && matches!(definition.declaration.kind, DeclarationKind::Enumeration(_))
    {
        if ty.nullable {
            return Err("nullable enumeration setter".into());
        }
        let path = super::Path::new(crate::names::definition_path(name, &definition.source.path));
        return Ok(rust! {r#"
            let s = v.to_utf16_string(vm)?;
            let Some(idl_value) = <$path as conversions::Enumeration>::from_string(&s) else {
                return Ok(Value::UNDEFINED);
            };
        "#});
    }
    property_setter_value(mapper, &ty, attributes, identifier)
}

pub(crate) fn property_setter_value(
    mapper: &TypeMapper<'_, '_>,
    ty: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
) -> Result<Source, String> {
    let conversion = converted_value(mapper, ty, attributes, identifier, "v", false)?;
    Ok(rust!("let idl_value = $conversion?;"))
}

pub fn branded_arguments(model: &Model<'_>, parameters: &[Argument]) -> Result<Source, String> {
    let mut bindings = Source::default();
    for parameter in parameters {
        let ty = model.resolve_type(&parameter.ty);
        let local = Ident::new(local_name(&parameter.name));
        let optional = parameter.optional && parameter.default_value.is_none();
        let layers = usize::from(optional) + usize::from(ty.nullable);
        let method = if ty.is_named("any") {
            "argument_unchecked"
        } else if ty.is_named("object") {
            "object_argument_unchecked"
        } else if matches!(&ty.kind, TypeKind::Parameterized {name,..} if name == "Promise") {
            if layers != 0 || parameter.variadic {
                return Err(format!("unsupported optional or variadic promise {}", parameter.name));
            }
            bindings.append(&rust!(
                "let $local = crate::bindings::world::StoredPromise::from($local);"
            ));
            continue;
        } else {
            continue;
        };
        if parameter.variadic && ty.is_named("any") {
            // NB: The argument list already holds StoredValues in a MarkedVec.
            continue;
        }
        if parameter.variadic {
            return Err(format!("variadic script value {}", parameter.name));
        }
        let method = Ident::new(method);
        let value = match layers {
            0 => rust!("let $local = unsafe { cx.$method($local) };"),
            1 => rust!("let $local = $local.map(|value| unsafe { cx.$method(value) });"),
            _ => rust! {r#"
                let $local = $local.map(|value| {
                    value.map(|value| unsafe { cx.$method(value) })
                });
            "#},
        };
        bindings.append(&rust! {r#"
            // SAFETY: The argument comes from the current native call.
            $value
        "#});
    }
    Ok(bindings)
}

pub fn argument(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    argument: &Argument,
    index: usize,
    selected: Option<Expr>,
) -> Result<Source, String> {
    for attribute in &argument.extended_attributes.0 {
        if !matches!(
            attribute.name.as_str(),
            "Clamp" | "EnforceRange" | "FlyString" | "LegacyNullToEmptyString" | "AllowShared" | "AllowResizable"
        ) {
            return Err(format!(
                "unsupported [{}] on argument {}",
                attribute.name, argument.name
            ));
        }
    }
    let ty = model.resolve_type(&argument.ty);
    let local = Ident::new(local_name(&argument.name));
    let value = if let Some(value) = &selected
        && !argument.variadic
    {
        value.clone()
    } else if ty.is_named("any") && ty.extended_attributes.0.is_empty() && argument.extended_attributes.0.is_empty() {
        Expr::new(if argument.variadic {
            "crate::bindings::world::StoredValue::from(v)"
        } else {
            "v"
        })
    } else {
        let conversion = converted_value(
            mapper,
            &ty,
            &argument.extended_attributes,
            &argument.name,
            "v",
            argument.variadic,
        )?;
        Expr::new(format!("{conversion}?"))
    };
    if argument.variadic {
        let mut storage = if mapper.holds_cells(&ty) {
            rust!("let $local = libjs_rust::api::MarkedVec::new(vm);")
        } else {
            rust!("let mut $local = Vec::with_capacity(vm.argument_count().saturating_sub($index));")
        };
        let mut index = index;
        if let Some(first) = selected {
            storage.append(&rust!("$local.push($first);"));
            index += 1;
        }
        return Ok(rust! {r#"
            $storage
            for i in $index..vm.argument_count() {
                let v = vm.argument(i);
                $local.push($value);
            }
        "#});
    }

    let mut source = Source::default();
    if selected.is_none() {
        source.append(&rust!("let v = vm.argument($index);"));
    }
    if !argument.optional {
        source.append(&rust!("let $local = $value;"));
        return Ok(source);
    }

    let (missing, present) = if let Some(literal) = &argument.default_value {
        (default_value(model, mapper, &ty, literal)?, value)
    } else {
        (Expr::new("None"), Expr::new(format!("Some({value})")))
    };
    source.append(&rust! {r#"
        let $local = if v.is_undefined() {
            $missing
        } else {
            $present
        };
    "#});
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(declarations: &str, list: &str) -> Result<String, String> {
        let modules = [Module::parse(SourceFile {
            path: "Encoding/Codec.idl".to_owned(),
            text: format!("{declarations} interface Codec {{ undefined run({list}); }};"),
        })?];
        let model = Model::resolve(&modules)?;
        let mapper = TypeMapper::new(&model);
        let MemberKind::Operation { arguments, .. } = &model.interfaces["Codec"].members[0].member.kind else {
            panic!()
        };
        let mut source = Source::default();
        for (index, parameter) in arguments.iter().enumerate() {
            source.append(&argument(&model, &mapper, parameter, index, None)?);
        }
        Ok(source.into_string())
    }

    #[test]
    fn string_conversions_follow_typedefs() {
        let aliases = "typedef DOMString Text; typedef Text Label;";
        let parameters = r#"[LegacyNullToEmptyString] Label value, optional Label suffix = """#;
        assert_eq!(
            emit(aliases, parameters).unwrap(),
            emit("", &parameters.replace("Label", "DOMString")).unwrap(),
        );
        assert!(emit("", parameters).unwrap_err().contains("unknown type Label"));
        let changed = emit("typedef USVString Label;", "Label value").unwrap();
        assert!(changed.contains("conversions::to_usv_string("));
    }

    #[test]
    fn script_values_keep_optional_and_nullable_layers() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Handler.idl".to_owned(),
            text: "interface Handler { undefined run(any data, optional object? target); };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let MemberKind::Operation { arguments, .. } = &model.interfaces["Handler"].members[0].member.kind else {
            panic!()
        };
        let source = branded_arguments(&model, arguments).unwrap().into_string();
        assert!(source.contains("cx.argument_unchecked(idl_data)"));
        assert!(source.contains("idl_target.map(|value|"));
        assert!(source.contains("value.map(|value| unsafe { cx.object_argument_unchecked(value) })"));
    }

    #[test]
    fn text_encoder_arguments() {
        let encode = emit("", r#"optional USVString input = """#).unwrap();
        assert!(encode.contains("let idl_input = if v.is_undefined()"));
        assert!(encode.contains(r#"conversions::UsvString::from_ascii(b"")"#));
        assert!(encode.contains("conversions::to_usv_string(vm, v)?"));
        let into = emit("", "USVString source, [AllowShared] Uint8Array destination").unwrap();
        assert!(into.contains("let idl_source = conversions::to_usv_string(vm, v)?;"));
        assert!(into.contains("let idl_destination = conversions::to_typed_array("));
        assert!(into.contains("libjs_rust::api::TypedArrayKind::Uint8Array,"));
        assert!(into.contains("allow_shared: true,"));
        assert!(into.contains("allow_resizable: false"));
        assert!(into.find("to_usv_string").unwrap() < into.find("vm.argument(1)").unwrap());
    }

    #[test]
    fn text_decoder_arguments() {
        let declarations = concat!(
            include_str!("../../../../Libraries/LibWeb/WebIDL/Buffers.idl"),
            "dictionary Options { boolean stream = false; };",
        );
        let construct = emit(
            declarations,
            r#"optional DOMString label = "utf-8", optional Options options = {}"#,
        )
        .unwrap();
        assert!(construct.contains(r#"ak::Utf16String::from_ascii(b"utf-8")"#));
        assert!(construct.contains("<crate::encoding::codec::Options as conversions::EmptyDictionary>::empty()"));
        assert!(construct.contains("<crate::encoding::codec::Options as conversions::FromJs>::from_js(vm, v)?"));
        let decode = emit(
            declarations,
            "optional AllowSharedBufferSource input, optional Options options = {}",
        )
        .unwrap();
        assert!(
            decode.contains("Some(<crate::encoding::codec::AllowSharedBufferSource as conversions::FromJs>::from_js(")
        );
    }

    #[test]
    fn defaults_use_idl_types_and_preserve_missing_and_null() {
        let source = emit(
            r#"enum Kind { "a-b", "b" }; typedef unsigned long Size;"#,
            r#"optional Size size = 1, optional Kind kind = "a-b", optional long? x, optional DOMString? y = null, optional ByteString method = "GET""#,
        )
        .unwrap();
        assert!(source.contains("1_u32"));
        assert!(source.contains(r#"ByteString::from_bytes(b"GET")"#));
        assert!(source.contains("crate::encoding::codec::Kind::AB"));
        assert!(source.contains("Some(conversions::nullable_from_js(v, false, || conversions::to_long(vm, v))?)"));
        assert!(source.contains("conversions::FromJs::from_js(vm, v)?"));
    }

    #[test]
    fn floating_point_defaults_respect_the_base_of_integer_tokens() {
        let source = emit(
            "",
            "optional double x = 010, optional float y = -0x1E, optional double z = 0.125",
        )
        .unwrap();
        assert!(source.contains("8.0_f64"));
        assert!(source.contains("-30.0_f32"));
        assert!(source.contains("0.125_f64"));
    }

    #[test]
    fn conversion_attributes_and_variadics() {
        let source = emit(
            "",
            "[EnforceRange] unsigned long x, [Clamp] unsigned short y, double... values",
        )
        .unwrap();
        assert!(source.contains("conversions::to_unsigned_long_enforcing_range(vm, v)?"));
        assert!(source.contains("conversions::to_unsigned_short_clamping(vm, v)?"));
        assert!(source.contains("for i in 2..vm.argument_count()"));
        assert!(source.contains(r#"idl_values.push(conversions::to_double(vm, v, "values")?);"#));
    }

    #[test]
    fn variadic_arguments_keep_script_values_alive_during_conversion() {
        let source = emit("", "DOMString name, any... arguments").unwrap();
        assert!(source.contains("let idl_arguments = libjs_rust::api::MarkedVec::new(vm);"));
        assert!(source.contains("for i in 1..vm.argument_count()"));
        assert!(source.contains("idl_arguments.push(crate::bindings::world::StoredValue::from(v));"));
    }

    #[test]
    fn setters_use_the_supplied_value() {
        let modules = [Module::parse(SourceFile {
            path: "Encoding/Codec.idl".to_owned(),
            text: "interface Codec { [LegacyNullToEmptyString] attribute DOMString label; };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let member = model.interfaces["Codec"].members[0].member;
        let MemberKind::Attribute { ty, name, .. } = &member.kind else {
            panic!()
        };
        let setter = setter_value(&model, &TypeMapper::new(&model), ty, &member.extended_attributes, name).unwrap();
        assert_eq!(
            setter.as_str(),
            "let idl_value = conversions::to_dom_string_treating_null_as_empty(vm, v)?;\n"
        );
    }

    #[test]
    fn legacy_null_to_empty_string_applies_to_the_string_member_only_at_the_annotated_use() {
        let modules = [Module::parse(SourceFile {
            path: "DOM/Sink.idl".to_owned(),
            text: "[ImplementedIn=Rust] interface TrustedHTML {};
                   [ImplementedIn=Rust] interface Sink {
                       [LegacyNullToEmptyString] attribute (TrustedHTML or DOMString) innerHTML;
                   };"
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let module = crate::emit::interface::Bindings::new(&model)
            .interface("Sink")
            .unwrap()
            .into_string();
        assert!(module.contains("TrustedHTMLOrDOMString::DOMString(ak::Utf16String::default())"));

        let source = emit(
            "typedef (long or DOMString) Input;",
            "[LegacyNullToEmptyString] Input legacy, Input ordinary",
        )
        .unwrap();
        assert_eq!(source.matches("if v.is_null()").count(), 1);
        assert!(source.contains("Input::DOMString(ak::Utf16String::default())"));
        assert_eq!(
            source.matches("Input as conversions::FromJs>::from_js(vm, v)").count(),
            2
        );

        for ty in ["(long or USVString)", "(long or DOMString)?", "(Options or DOMString)"] {
            let error = emit(
                "dictionary Options { required long id; };",
                &format!("[LegacyNullToEmptyString] {ty} value"),
            )
            .unwrap_err();
            assert!(error.contains("requires a non-nullable DOMString"), "{error}");
        }
    }

    #[test]
    fn variadic_arguments_keep_nulls_in_position() {
        let output = emit("", "long?... values").unwrap();
        assert!(output.contains("for i in 0..vm.argument_count()"));
        assert!(
            output
                .contains("idl_values.push(conversions::nullable_from_js(v, false, || conversions::to_long(vm, v))?)")
        );
    }

    #[test]
    fn data_view_uses_its_declared_buffer_rules() {
        let output = emit("", "[AllowShared, AllowResizable] DataView view").unwrap();
        assert!(output.contains("conversions::to_data_view(vm, v, &conversions::BufferSourceRules"));
        assert!(output.contains("allow_shared: true, allow_resizable: true"));
    }

    #[test]
    fn bigint_preserves_its_native_type_in_nested_conversions() {
        let output = emit("", "bigint count, bigint? size, (bigint or undefined) limit").unwrap();
        assert!(
            output.contains("<libjs_rust::api::Gc<libjs_rust::api::BigInt> as conversions::FromJs>::from_js(vm, v)?")
        );
        assert!(output.contains("let idl_size = conversions::FromJs::from_js(vm, v)?;"));
        assert!(output.contains("map(|conversions::MaybeUndefined(value)| value)"));
    }

    #[test]
    fn async_sequences_convert_elements_only_when_iterated() {
        let output = emit(
            "",
            "async_sequence<long> values, sequence<async_sequence<DOMString>> nested, async_sequence<Promise<long>> promises",
        )
        .unwrap();
        assert_eq!(output.matches("async_sequence::AsyncSequence::from_js").count(), 3);
        assert!(output.contains("let element: i32 = (conversions::to_long(vm, value))?"));
        assert!(output.contains("conversions::to_promise(vm, value).map(crate::bindings::world::StoredPromise::from)"));
        assert!(output.contains("libjs_rust::api::MarkedVec::new(vm)"));

        let modules = [Module::parse(SourceFile {
            path: "Example/Options.idl".to_owned(),
            text: "dictionary Options { async_sequence<async_sequence<any>> streams; };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let output = crate::emit::declarations::dictionary_from_js(&TypeMapper::new(&model), "Options")
            .unwrap()
            .into_string();
        assert_eq!(output.matches("async_sequence::AsyncSequence::from_js").count(), 2);
        assert!(output.contains("|cx, value| { let value = value.raw();"));
    }

    #[test]
    fn async_elements_are_rooted_only_during_the_conversion() {
        let output = emit(
            "",
            "async_sequence<sequence<object>> values, async_sequence<(DOMString or undefined)> notes",
        )
        .unwrap();
        assert!(output.contains("let element: libjs_rust::api::MarkedVec<'_, crate::bindings::world::StoredValue>"));
        assert!(output.contains("crate::bindings::world::StoredValue::from"));
        assert!(output.contains("conversions::MaybeUndefined(element).to_js(cx)"));
    }

    #[test]
    fn cached_frozen_array_setters_pass_rooted_elements() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Metadata.idl".to_owned(),
            text: "interface Metadata { [ReturnsJSValue] attribute FrozenArray<object> artwork; };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let member = model.interfaces["Metadata"].members[0].member;
        let MemberKind::Attribute { ty, name, .. } = &member.kind else {
            panic!()
        };
        let output = setter_value(&model, &TypeMapper::new(&model), ty, &member.extended_attributes, name).unwrap();
        assert!(
            output
                .as_str()
                .contains("conversions::sequence_from_js(vm, v, libjs_rust::api::MarkedVec::new(vm)")
        );
        assert!(output.as_str().contains("StoredValue::from"));
    }

    #[test]
    fn frozen_arrays_use_their_own_input_conversion() {
        let output = emit("", "FrozenArray<long> values, sequence<FrozenArray<USVString>> groups").unwrap();
        assert_eq!(output.matches("conversions::frozen_array_from_js").count(), 2);
        assert_eq!(output.matches("conversions::sequence_from_js").count(), 1);
    }

    #[test]
    fn infer_only_unannotated_unrooted_sequences() {
        let source = emit(
            r#"enum Kind { "kind" }; [ImplementedIn=Rust] interface Item {};"#,
            "sequence<Kind?> kinds, sequence<USVString>? names, sequence<Item> items, sequence<[Clamp] unsigned long> limits",
        )
        .unwrap();
        assert!(source.contains("let idl_kinds = conversions::FromJs::from_js(vm, v)?;"));
        assert!(source.contains("let idl_names = conversions::FromJs::from_js(vm, v)?;"));
        assert!(
            source.contains("let idl_items = conversions::sequence_from_js(vm, v, libjs_rust::api::MarkedVec::new(vm)")
        );
        assert!(source.contains("conversions::to_unsigned_long_clamping(vm, value)"));
    }

    #[test]
    fn union_defaults_preserve_undefined_and_null() {
        let output = emit(
            "",
            "optional (long or undefined) first = undefined, optional (long or undefined) second = 42",
        )
        .unwrap();
        assert!(output.contains("if v.is_undefined() { Ok(None) } else { conversions::to_long(vm, v).map(Some) }"));
        assert!(output.contains("Some(42_i32)"));
        let output = emit(
            "typedef (DOMString or long or undefined) Choice; typedef (boolean or DOMString?) Answer;",
            "optional Choice? first = undefined, optional Answer second = null",
        )
        .unwrap();
        assert!(output.contains("Choice::Undefined)"));
        assert!(output.contains("Answer::Null"));
        assert!(output.contains("nullable_from_js(v, true,"));
    }

    #[test]
    fn undefined_union_inputs_retain_nullability() {
        let source = emit(
            "",
            "(DOMString or undefined) label, (undefined or USVString)? name, DOMString? nullable",
        )
        .unwrap();
        assert!(source.contains("map(|conversions::MaybeUndefined(value)| value)?"));
        assert!(source.contains("map(|value: Option<_>| value.map(|conversions::MaybeUndefined(value)| value))?"));
        assert!(source.contains("let idl_nullable = conversions::FromJs::from_js(vm, v)?"));
    }

    #[test]
    fn string_records_use_their_own_conversion() {
        let source = emit(
            "",
            "record<USVString, USVString> params, record<ByteString, ByteString> headers, sequence<USVString> values",
        )
        .unwrap();
        assert_eq!(source.matches("map(|conversions::Record(entries)| entries)").count(), 2);
        assert!(source.contains("let idl_values = conversions::FromJs::from_js(vm, v)?"));
    }

    #[test]
    fn sequence_and_record_values_are_converted_in_order() {
        let source = emit(
            "",
            "sequence<long> values, record<DOMString, boolean> options, sequence<object> objects",
        )
        .unwrap();
        assert!(source.contains("|value| conversions::to_long(vm, value)"));
        assert!(source.contains("|key| conversions::to_dom_string(vm, key)"));
        assert!(source.contains("|value| conversions::to_boolean(value)"));
        assert!(source.contains("libjs_rust::api::MarkedVec::new(vm)"));
        assert!(source.contains("StoredValue::from(libjs_rust::api::Value::from_object(object))"));
    }

    #[test]
    fn callbacks_convert_the_result_in_the_callback_vm() {
        let source = emit(
            "callback Formatter = DOMString(); callback interface Filter { boolean test(); };",
            "Formatter formatter, Filter filter",
        )
        .unwrap();
        assert!(source.contains("TypedCallbackFunction::from_js("));
        assert!(source.contains("|vm, value| conversions::to_dom_string(vm, value)"));
        assert!(source.contains("TypedCallbackInterface::from_js("));
        assert!(source.contains(r#""test""#));
        assert!(source.contains("|_vm, value| conversions::to_boolean(value)"));
    }

    #[test]
    fn collection_elements_cannot_borrow_the_conversion_vm() {
        let error = emit(
            "dictionary Options { sequence<object> list; };",
            "sequence<Options> entries",
        )
        .unwrap_err();
        assert!(
            error.contains("dictionary Options containing rooted collections"),
            "{error}"
        );
        assert!(
            emit(
                "dictionary Options { sequence<long> list; };",
                "sequence<Options> entries"
            )
            .is_ok()
        );
    }

    #[test]
    fn rejects_invalid_annotations_and_defaults() {
        assert!(emit("", "[Clamp] boolean flag").is_err());
        assert!(emit("", "[Clamp, EnforceRange] unsigned long size").is_err());
        assert!(emit("", "optional long size = true").is_err());
        assert!(
            emit(
                "dictionary D { required long x; }; dictionary E : D {};",
                "optional E options = {}"
            )
            .is_err()
        );
    }
}
