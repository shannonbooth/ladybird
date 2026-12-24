/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Expr, Ident, Source, rust};
use crate::names::{enumeration_variant, local_name};
use crate::overloads::{includes_a_nullable_type, includes_undefined};
use crate::resolve::Model;
use crate::syntax::{
    Argument, ArgumentKind, DeclarationKind, DefaultValue, ExtendedAttributes, Type, TypeKind, TypeName,
};
use crate::types::{BufferUnion, RustType, TypeMapper, UseSite};

fn buffer_rules(idl_type: &Type, attributes: &ExtendedAttributes) -> Expr {
    let has = |name| idl_type.extended_attributes.contains(name) || attributes.contains(name);
    let shared = has("AllowShared");
    let resizable = has("AllowResizable");
    Expr::new(format!(
        "&conversions::BufferSourceRules {{ allow_shared: {shared}, allow_resizable: {resizable} }}"
    ))
}

pub(super) fn conversion(
    mapper: &TypeMapper<'_, '_>,
    idl_type: &Type,
    attributes: &ExtendedAttributes,
    identifier: &Expr,
    value: &Ident,
) -> Result<Expr, String> {
    let has = |name| idl_type.extended_attributes.contains(name) || attributes.contains(name);
    idl_type.check_type_attributes()?;
    let name = idl_type.kind.name();
    if has("LegacyNullToEmptyString") && (idl_type.nullable || !idl_type.is(TypeName::DomString)) {
        return Err(format!(
            "[LegacyNullToEmptyString] requires a non-nullable DOMString for {identifier}"
        ));
    }

    let buffer = |method: &str| {
        let rules = buffer_rules(idl_type, attributes);
        format!("conversions::{method}(vm, {value}, {rules})")
    };
    let storage = || {
        if idl_type
            .kind
            .children()
            .iter()
            .any(|idl_type| mapper.holds_cells(idl_type))
        {
            "libjs_rust::api::MarkedVec::new(vm)"
        } else {
            "Vec::new()"
        }
    };
    let convert = |element: &Type, name: &str| {
        converter(
            mapper,
            element,
            identifier,
            name,
            mapper.element_site(idl_type, UseSite::Argument),
        )
    };
    let expression = match &idl_type.kind {
        TypeKind::Named(n) if n.is_integer() => {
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
            format!("conversions::to_{}{suffix}(vm, {value})", name.replace(' ', "_"))
        }
        _ if has("Clamp") || has("EnforceRange") => {
            return Err(format!("integer annotation on {identifier} of type {name}"));
        }
        TypeKind::Named(TypeName::Boolean) => format!("conversions::to_boolean({value})"),
        TypeKind::Named(TypeName::Float | TypeName::Double) => {
            format!("conversions::to_{name}(vm, {value}, {identifier})")
        }
        TypeKind::Named(TypeName::UnrestrictedFloat) => format!("conversions::to_unrestricted_float(vm, {value})"),
        TypeKind::Named(TypeName::UnrestrictedDouble) => format!("conversions::to_unrestricted_double(vm, {value})"),
        TypeKind::Named(TypeName::DomString) if has("LegacyNullToEmptyString") => {
            format!("conversions::to_dom_string_treating_null_as_empty(vm, {value})")
        }
        TypeKind::Named(TypeName::DomString) => format!("conversions::to_dom_string(vm, {value})"),
        TypeKind::Named(TypeName::UsvString) => format!("conversions::to_usv_string(vm, {value})"),
        TypeKind::Named(TypeName::ByteString) => format!("conversions::to_byte_string(vm, {value})"),
        TypeKind::Named(TypeName::Any) => {
            format!("libjs_rust::api::ThrowCompletionOr::<libjs_rust::api::Value>::Ok({value})")
        }
        TypeKind::Named(TypeName::Object) => format!("conversions::to_object(vm, {value})"),
        TypeKind::Named(TypeName::BigInt) => {
            format!("<libjs_rust::api::Gc<libjs_rust::api::BigInt> as conversions::FromJs>::from_js(vm, {value})")
        }
        TypeKind::Promise(_) => format!("conversions::to_promise(vm, {value})"),
        TypeKind::AsyncSequence(element) => {
            let convert = async_sequence_converter(mapper, element, identifier)?;
            rust! {r#"
                crate::bindings::async_sequence::AsyncSequence::from_js(vm, $value,
                    $convert
                )
            "#}
            .as_str()
            .trim_end()
            .to_owned()
        }
        TypeKind::Sequence(element) | TypeKind::FrozenArray(element) => {
            let method = if idl_type.is_frozen_array() {
                "frozen_array_from_js"
            } else {
                "sequence_from_js"
            };
            let item = convert(element, "value")?;
            format!("conversions::{method}(vm, {value}, {}, {item})", storage())
        }
        TypeKind::Record(pair) => {
            let key = convert(&pair[0], "key")?;
            let item = convert(&pair[1], "value")?;
            format!("conversions::record_from_js(vm, {value}, {}, {key}, {item})", storage())
        }
        TypeKind::Named(TypeName::ArrayBuffer) if has("AllowShared") => {
            return Err(format!("unsupported [AllowShared] ArrayBuffer for {identifier}"));
        }
        TypeKind::Named(TypeName::ArrayBuffer) => buffer("to_array_buffer"),
        TypeKind::Named(TypeName::SharedArrayBuffer) => buffer("to_shared_array_buffer"),
        TypeKind::Named(TypeName::DataView) => buffer("to_data_view"),
        TypeKind::Named(TypeName::TypedArray(_)) => {
            let rules = buffer_rules(idl_type, attributes);
            format!(
                "conversions::to_typed_array(vm, {value}, libjs_rust::api::TypedArrayKind::{name}, {name:?}, {rules})"
            )
        }
        _ => match mapper.non_nullable_type(idl_type, UseSite::Conversion)? {
            RustType::Buffer(BufferUnion::BufferSource) => buffer("to_buffer_source"),
            RustType::Buffer(BufferUnion::ArrayBufferView) => buffer("to_array_buffer_view"),
            RustType::Definition { path, borrows_vm } => {
                if matches!(idl_type.kind, TypeKind::Union(_)) && (has("AllowShared") || has("AllowResizable")) {
                    return Err(format!(
                        "buffer annotations must be on the union members of {identifier}"
                    ));
                }
                if matches!(idl_type.kind, TypeKind::Union(_)) && mapper.classify_union(idl_type)?.requires_identifier()
                {
                    format!("{path}::from_js_with_identifier(vm, {value}, {identifier})")
                } else if borrows_vm {
                    format!("{path}::from_js(vm, {value})")
                } else {
                    format!("<{path} as conversions::FromJs>::from_js(vm, {value})")
                }
            }
            RustType::Callback(callback) => {
                format!("crate::bindings::callback::{callback}::from_js(vm, {value})")
            }
            RustType::TypedCallback { .. } => {
                let (operation, return_type) = mapper
                    .typed_callback_signature(name)
                    .ok_or_else(|| format!("{name} has no typed callback signature"))?;
                let convert = callback_converter(mapper, &return_type, identifier)?;
                if let Some(operation) = operation {
                    format!(
                        "crate::bindings::callback::TypedCallbackInterface::from_js(vm, {value}, {operation:?}, {convert})"
                    )
                } else {
                    format!("crate::bindings::callback::TypedCallbackFunction::from_js(vm, {value}, {convert})")
                }
            }
            RustType::Exact(path) => format!("crate::bindings::interface::to_interface::<{path}>(vm, {value})"),
            RustType::Polymorphic(path) => {
                format!("crate::bindings::interface::to_polymorphic::<{path}, _>(vm, {value})")
            }
            _ => return Err(format!("unsupported conversion for {identifier} of type {name}")),
        },
    };
    Ok(Expr::new(expression))
}

pub(super) fn converted_value(
    mapper: &TypeMapper<'_, '_>,
    idl_type: &Type,
    attributes: &ExtendedAttributes,
    identifier: &Expr,
    name: &str,
    site: UseSite,
) -> Result<Expr, String> {
    if matches!(idl_type.kind, TypeKind::Union(_))
        && idl_type.member_or_undefined().is_none()
        && !idl_type.nullable
        && (attributes.contains("LegacyNullToEmptyString")
            || idl_type.extended_attributes.contains("LegacyNullToEmptyString"))
    {
        let members = mapper.classify_union(idl_type)?;
        if members.dictionary.is_none()
            && let Some(string) = members.string.filter(|member| member.is(TypeName::DomString))
        {
            let path = mapper.union_path(idl_type)?;
            let variant = mapper.union_variant(&string)?;
            let mut idl_type = idl_type.clone();
            let mut attributes = attributes.clone();
            for list in [&mut idl_type.extended_attributes, &mut attributes] {
                list.0.retain(|attribute| attribute.name != "LegacyNullToEmptyString");
            }
            let conversion = converted_value(mapper, &idl_type, &attributes, identifier, name, site)?;
            // 1. If V is null and the conversion is to an IDL type associated with the [LegacyNullToEmptyString]
            //    extended attribute, then return the DOMString value that represents the empty string.
            return Ok(Expr::new(format!(
                "if {name}.is_null() {{ Ok({path}::{variant}(ak::Utf16String::default())) }} else {{ {conversion} }}"
            )));
        }
    }
    let mut expression = if let Some(other) = idl_type.member_or_undefined() {
        let conversion = converted_value(mapper, other, attributes, identifier, name, UseSite::Conversion)?;
        // 1. If the union type includes undefined and V is undefined, then return the unique undefined value.
        format!("if {name}.is_undefined() {{ Ok(None) }} else {{ {conversion}.map(Some) }}")
    } else {
        conversion(mapper, idl_type, attributes, identifier, &Ident::new(name))?.to_string()
    };
    if site == UseSite::Stored && idl_type.is(TypeName::Any) {
        expression.push_str(".map(crate::bindings::world::StoredValue::from)");
    } else if site == UseSite::Stored && idl_type.is(TypeName::Object) {
        expression.push_str(
            ".map(|object| crate::bindings::world::StoredValue::from(libjs_rust::api::Value::from_object(object)))",
        );
    } else if site == UseSite::Stored && matches!(&idl_type.kind, TypeKind::Promise(_)) {
        expression.push_str(".map(crate::bindings::world::StoredPromise::from)");
    }
    if idl_type.nullable {
        let includes_undefined = includes_undefined(idl_type);
        expression = format!("conversions::nullable_from_js({name}, {includes_undefined}, || {expression})");
    }
    Ok(Expr::new(expression))
}

pub(super) fn async_sequence_converter(
    mapper: &TypeMapper<'_, '_>,
    element: &Type,
    identifier: &Expr,
) -> Result<Source, String> {
    let native = super::Type::new(mapper.rust_type(element, UseSite::Stored)?.to_string());
    let conversion = converted_value(
        mapper,
        element,
        &ExtendedAttributes::default(),
        identifier,
        "value",
        UseSite::Stored,
    )?;
    let result = if element.is_frozen_array() {
        rust!("element.to_js(cx)")
    } else {
        super::declarations::to_js(mapper, element, &Expr::new("element"))?
    };
    let vm = if element.is(TypeName::Boolean) || element.is(TypeName::Any) {
        Source::default()
    } else {
        rust!("let vm = cx.vm();")
    };
    // NB: The element's roots belong to this iteration.
    Ok(rust! {r#"
        |cx, value| {
            $vm
            let value = value.raw();
            let element: $native = ($conversion)?;
            let result = {
                $result
            }?;
            Ok(crate::bindings::world::ToWorldValue::to_world_value(result, cx))
        }
    "#})
}

fn element_conversion(
    mapper: &TypeMapper<'_, '_>,
    idl_type: &Type,
    identifier: &Expr,
    name: &str,
    site: UseSite,
) -> Result<Expr, String> {
    if let TypeKind::Named(dictionary) = &idl_type.kind
        && mapper.model.dictionaries.contains_key(dictionary.as_str())
        && mapper.dictionary_borrows_vm(dictionary.as_str())
    {
        return Err(format!(
            "cannot use dictionary {dictionary} containing rooted collections as an element in {identifier}"
        ));
    }
    if matches!(&idl_type.kind, TypeKind::Sequence(_) | TypeKind::Record(_))
        && mapper.holds_cells(idl_type)
        && site != UseSite::Stored
    {
        return Err(format!("nested collection of cells in {identifier}"));
    }
    converted_value(mapper, idl_type, &ExtendedAttributes::default(), identifier, name, site)
}

pub(super) fn converter(
    mapper: &TypeMapper<'_, '_>,
    idl_type: &Type,
    identifier: &Expr,
    name: &str,
    site: UseSite,
) -> Result<Expr, String> {
    let expression = element_conversion(mapper, idl_type, identifier, name, site)?;
    Ok(Expr::new(format!("|{name}| {expression}")))
}

fn callback_converter(mapper: &TypeMapper<'_, '_>, idl_type: &Type, identifier: &Expr) -> Result<Expr, String> {
    let expression = element_conversion(mapper, idl_type, identifier, "value", UseSite::Conversion)?;
    let vm = if idl_type.is(TypeName::Boolean) { "_vm" } else { "vm" };
    Ok(Expr::new(format!("|{vm}, value| {expression}")))
}

pub(crate) fn default_value(
    mapper: &TypeMapper<'_, '_>,
    idl_type: &Type,
    literal: &DefaultValue,
    site: UseSite,
) -> Result<Expr, String> {
    let model = mapper.model;
    if idl_type.nullable {
        if matches!(literal, DefaultValue::Null) {
            return Ok(Expr::new("None"));
        }
        let mut inner = idl_type.clone();
        inner.nullable = false;
        let value = default_value(mapper, &inner, literal, site)?;
        return Ok(Expr::new(format!("Some({value})")));
    }
    let native = mapper.rust_type(idl_type, site)?;
    let invalid = || format!("unsupported default {literal:?} for {native}");
    let expression = match &idl_type.kind {
        TypeKind::Named(name) => match (name, literal) {
            (_, DefaultValue::String(text)) if name.is_string() && text.is_ascii() => match name {
                TypeName::UsvString => format!("conversions::UsvString::from_ascii(b{text:?})"),
                TypeName::ByteString => format!("conversions::ByteString::from_bytes(b{text:?})"),
                _ => format!("ak::Utf16String::from_ascii(b{text:?})"),
            },
            (TypeName::Boolean, DefaultValue::Boolean(value)) => value.to_string(),
            (TypeName::Any, DefaultValue::Null | DefaultValue::Undefined) => {
                let value = match native {
                    RustType::WorldValue => "crate::bindings::world::Value",
                    RustType::StoredValue => "crate::bindings::world::StoredValue",
                    RustType::Value => "libjs_rust::api::Value",
                    _ => return Err(invalid()),
                };
                let constant = if matches!(literal, DefaultValue::Null) {
                    "NULL"
                } else {
                    "UNDEFINED"
                };
                format!("{value}::{constant}")
            }
            (_, DefaultValue::Number(literal)) if name.is_integer() => {
                let value = crate::integer::integer_value(name, literal)?;
                format!("{value}_{native}")
            }
            (_, DefaultValue::Number(literal)) if name.is_numeric() => {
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
                match (&model.definitions[name.as_str()].declaration.kind, literal) {
                    (DeclarationKind::Dictionary { .. }, DefaultValue::EmptyDictionary) => {
                        if let Some(name) = model.required_member_owner(name.as_str()) {
                            return Err(format!("{name} has required members and cannot default to {{}}"));
                        }
                        if *borrows_vm {
                            format!("{path}::empty(vm)")
                        } else {
                            format!("<{path} as conversions::EmptyDictionary>::empty()")
                        }
                    }
                    (DeclarationKind::Enumeration(values), DefaultValue::String(value)) if values.contains(value) => {
                        format!("{path}::{}", enumeration_variant(value)?)
                    }
                    _ => return Err(invalid()),
                }
            }
        },
        TypeKind::Sequence(_) if matches!(literal, DefaultValue::EmptySequence) => {
            if native.borrows_vm() {
                "libjs_rust::api::MarkedVec::new(vm)".to_owned()
            } else {
                "Vec::new()".to_owned()
            }
        }
        TypeKind::Union(_) => {
            if let Some(other) = idl_type.member_or_undefined() {
                if matches!(literal, DefaultValue::Undefined) {
                    return Ok(Expr::new("None"));
                }
                let value = default_value(mapper, other, literal, UseSite::Conversion)?;
                return Ok(Expr::new(format!("Some({value})")));
            }
            let RustType::Definition { path, .. } = &native else {
                return Err(invalid());
            };
            if matches!(literal, DefaultValue::Undefined) && includes_undefined(idl_type) {
                return Ok(Expr::new(format!("{path}::Undefined")));
            }
            if matches!(literal, DefaultValue::Null) && includes_a_nullable_type(idl_type) {
                return Ok(Expr::new(format!("{path}::Null")));
            }
            let mut candidates = Vec::new();
            for member in mapper.union_members(idl_type) {
                if let Ok(value) = default_value(mapper, &member, literal, UseSite::Conversion) {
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
    mapper: &TypeMapper<'_, '_>,
    idl_type: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
) -> Result<Source, String> {
    let model = mapper.model;
    let mut idl_type = model.resolve_type(idl_type);
    // NB: The implementation owns the cached frozen array and accepts its elements.
    if idl_type.is_frozen_array_of_objects()
        && let TypeKind::FrozenArray(element) = idl_type.kind
    {
        idl_type.kind = TypeKind::Sequence(element);
    }
    if idl_type.is(TypeName::Any) {
        return Ok(rust!("let idl_value = v;"));
    }
    if let TypeKind::Named(name) = &idl_type.kind
        && let Some(definition) = model.definitions.get(name.as_str())
        && matches!(definition.declaration.kind, DeclarationKind::Enumeration(_))
    {
        if idl_type.nullable {
            return Err("nullable enumeration setter".into());
        }
        let path = super::Path::new(crate::names::definition_path(name.as_str(), &definition.source.path));
        return Ok(rust! {r#"
            let s = v.to_utf16_string(vm)?;
            let Some(idl_value) = <$path as conversions::Enumeration>::from_string(&s) else {
                return Ok(Value::UNDEFINED);
            };
        "#});
    }
    property_setter_value(mapper, &idl_type, attributes, identifier)
}

pub(crate) fn property_setter_value(
    mapper: &TypeMapper<'_, '_>,
    idl_type: &Type,
    attributes: &ExtendedAttributes,
    identifier: &str,
) -> Result<Source, String> {
    let conversion = converted_value(
        mapper,
        idl_type,
        attributes,
        &Expr::string_literal(identifier),
        "v",
        UseSite::Conversion,
    )?;
    Ok(rust!("let idl_value = $conversion?;"))
}

pub(super) fn has_script_arguments(model: &Model<'_>, parameters: &[Argument]) -> bool {
    parameters.iter().any(|argument| {
        let idl_type = model.resolve_type(&argument.idl_type);
        !argument.is_variadic() && idl_type.is_any_or_object()
    })
}

pub fn branded_arguments(model: &Model<'_>, parameters: &[Argument]) -> Result<Source, String> {
    let mut bindings = Source::default();
    for parameter in parameters {
        let idl_type = model.resolve_type(&parameter.idl_type);
        let local = Ident::new(local_name(&parameter.name));
        if matches!(&idl_type.kind, TypeKind::Promise(_)) {
            if idl_type.nullable
                || matches!(
                    parameter.kind,
                    ArgumentKind::Optional { default: None } | ArgumentKind::Variadic
                )
            {
                return Err(format!("unsupported optional or variadic promise {}", parameter.name));
            }
            rust!(
                bindings,
                "let $local = crate::bindings::world::StoredPromise::from($local);"
            );
        } else if parameter.is_variadic() && idl_type.is(TypeName::Object) {
            return Err(format!("variadic script value {}", parameter.name));
        }
    }
    Ok(bindings)
}

pub(super) enum ArgumentValue {
    Read,
    Distinguishing,
    Converted(Expr),
}

pub(super) fn argument(
    mapper: &TypeMapper<'_, '_>,
    argument: &Argument,
    index: usize,
    input: ArgumentValue,
) -> Result<Source, String> {
    let model = mapper.model;
    let idl_type = model.resolve_type(&argument.idl_type);
    let local = Ident::new(local_name(&argument.name));
    let script_value = !argument.is_variadic() && idl_type.is_any_or_object();
    let value = if script_value {
        if idl_type.is(TypeName::Any) {
            Expr::new("argument")
        } else if idl_type.nullable {
            Expr::new("if argument.raw().is_nullish() { None } else { Some(argument.to_object(vm)?) }")
        } else {
            Expr::new("argument.to_object(vm)?")
        }
    } else if let ArgumentValue::Converted(value) = &input
        && !argument.is_variadic()
    {
        value.clone()
    } else if idl_type.is(TypeName::Any) && idl_type.extended_attributes.0.is_empty() {
        Expr::new("crate::bindings::world::StoredValue::from(v)")
    } else {
        let conversion = converted_value(
            mapper,
            &idl_type,
            &ExtendedAttributes::default(),
            &Expr::string_literal(&argument.name),
            "v",
            if argument.is_variadic() {
                UseSite::Stored
            } else {
                UseSite::Conversion
            },
        )?;
        Expr::new(format!("{conversion}?"))
    };
    if argument.is_variadic() {
        let mut storage = if mapper.holds_cells(&idl_type) {
            rust!("let $local = libjs_rust::api::MarkedVec::new(vm);")
        } else {
            rust!("let mut $local = Vec::with_capacity(vm.argument_count().saturating_sub($index));")
        };
        let mut index = index;
        if !matches!(input, ArgumentValue::Read) {
            let first = match &input {
                ArgumentValue::Converted(first) => first,
                _ => &value,
            };
            rust!(storage, "$local.push($first);");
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
    if matches!(input, ArgumentValue::Read) {
        if script_value {
            rust!(source, "let argument = vm.script_argument($index);");
        } else {
            rust!(source, "let v = vm.argument($index);");
        }
    }
    let ArgumentKind::Optional { default } = &argument.kind else {
        rust!(source, "let $local = $value;");
        return Ok(source);
    };

    let (missing, present) = if let Some(literal) = default {
        let default = default_value(mapper, &idl_type, literal, UseSite::Argument)?;
        (default, value)
    } else {
        (Expr::new("None"), Expr::new(format!("Some({value})")))
    };
    let input = Ident::new(if script_value { "argument" } else { "v" });
    rust! {source, r#"
        let $local = if $input.is_undefined() {
            $missing
        } else {
            $present
        };
    "#}
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::Module;
    use crate::syntax::MemberKind;

    fn emit(declarations: &str, list: &str) -> Result<String, String> {
        let modules = [Module::fixture(
            "Encoding/Codec.idl",
            format!("{declarations} interface Codec {{ undefined run({list}); }};"),
        )?];
        let model = Model::resolve(&modules)?;
        let mapper = TypeMapper::new(&model);
        let MemberKind::Operation { arguments, .. } = &model.interfaces["Codec"].members[0].member.kind else {
            panic!()
        };
        let mut source = Source::default();
        for (index, parameter) in arguments.iter().enumerate() {
            source.append(&argument(&mapper, parameter, index, ArgumentValue::Read)?);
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
        let modules = [Module::fixture(
            "Example/Handler.idl",
            "interface Handler { undefined run(any data, optional object? target); };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let MemberKind::Operation { arguments, .. } = &model.interfaces["Handler"].members[0].member.kind else {
            panic!()
        };
        assert!(has_script_arguments(&model, arguments));
        let output = emit("", "any data, optional object? target").unwrap();
        assert!(output.contains("let argument = vm.script_argument(0);"));
        assert!(output.contains("let idl_data = argument;"));
        assert!(output.contains("let idl_target = if argument.is_undefined()"));
        assert!(output.contains("Some(if argument.raw().is_nullish()"));
        assert!(output.contains("Some(argument.to_object(vm)?)"));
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
        assert!(source.contains("nullable_from_js(v, false, || conversions::to_dom_string(vm, v))"));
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
        let modules = [Module::fixture(
            "Encoding/Codec.idl",
            "interface Codec { [LegacyNullToEmptyString] attribute DOMString label; };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let member = model.interfaces["Codec"].members[0].member;
        let MemberKind::Attribute { idl_type, name, .. } = &member.kind else {
            panic!()
        };
        let setter = setter_value(&TypeMapper::new(&model), idl_type, &member.extended_attributes, name).unwrap();
        assert_eq!(
            setter.as_str(),
            "let idl_value = conversions::to_dom_string_treating_null_as_empty(vm, v)?;\n"
        );
    }

    #[test]
    fn legacy_null_to_empty_string_applies_to_the_string_member_only_at_the_annotated_use() {
        let modules = [Module::fixture(
            "DOM/Sink.idl",
            "[ImplementedIn=Rust] interface TrustedHTML {};
                   [ImplementedIn=Rust] interface Sink {
                       [LegacyNullToEmptyString] attribute (TrustedHTML or DOMString) innerHTML;
                   };",
        )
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

        for idl_type in ["(long or USVString)", "(long or DOMString)?", "(Options or DOMString)"] {
            let error = emit(
                "dictionary Options { required long id; };",
                &format!("[LegacyNullToEmptyString] {idl_type} value"),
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
        assert!(output.contains("let idl_size = conversions::nullable_from_js(v, false,"));
        assert!(output.contains("let idl_limit = if v.is_undefined() { Ok(None) }"));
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

        let modules = [Module::fixture(
            "Example/Options.idl",
            "dictionary Options { async_sequence<async_sequence<any>> streams; };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let output = crate::emit::declarations::dictionary_from_js(&TypeMapper::new(&model), "Options")
            .unwrap()
            .into_string();
        assert_eq!(output.matches("async_sequence::AsyncSequence::from_js").count(), 2);
        let inner = output.rsplit_once("|cx, value| {\n").unwrap().1;
        assert!(inner.trim_start().starts_with("let value = value.raw();"));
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
        let modules = [Module::fixture(
            "Example/Metadata.idl",
            "interface Metadata { attribute FrozenArray<object> artwork; };",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let member = model.interfaces["Metadata"].members[0].member;
        let MemberKind::Attribute { idl_type, name, .. } = &member.kind else {
            panic!()
        };
        let output = setter_value(&TypeMapper::new(&model), idl_type, &member.extended_attributes, name).unwrap();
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
    fn sequence_conversions_preserve_element_types_and_annotations() {
        let source = emit(
            r#"enum Kind { "kind" }; [ImplementedIn=Rust] interface Item {};"#,
            "sequence<Kind?> kinds, sequence<USVString>? names, sequence<Item> items, sequence<[Clamp] unsigned long> limits",
        )
        .unwrap();
        assert!(source.contains(
            "let idl_kinds = conversions::sequence_from_js(vm, v, Vec::new(), |value| conversions::nullable_from_js("
        ));
        assert!(
            source
                .contains("let idl_names = conversions::nullable_from_js(v, false, || conversions::sequence_from_js(")
        );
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
        assert!(source.contains("let idl_label = if v.is_undefined() { Ok(None) }"));
        assert!(source.contains("let idl_name = conversions::nullable_from_js(v, true, || if v.is_undefined()"));
        assert!(source.contains("let idl_nullable = conversions::nullable_from_js(v, false,"));
    }

    #[test]
    fn string_records_use_their_own_conversion() {
        let source = emit(
            "",
            "record<USVString, USVString> params, record<ByteString, ByteString> headers, sequence<USVString> values",
        )
        .unwrap();
        assert_eq!(source.matches("conversions::record_from_js(").count(), 2);
        assert!(source.contains("let idl_values = conversions::sequence_from_js("));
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
    fn callback_results_cannot_borrow_the_callback_vm() {
        let source = emit(
            "dictionary Rooted { sequence<object> objects; };
             callback GetRooted = Rooted ();
             callback GetObjects = sequence<object> ();",
            "GetRooted getRooted, GetObjects getObjects",
        )
        .unwrap();
        assert_eq!(source.matches("::CallbackFunction::from_js(").count(), 2);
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
