/*
 * Copyright (c) 2025-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub(crate) fn is_ident(text: &str) -> bool {
    let text = text.strip_prefix("r#").unwrap_or(text);
    text != "_"
        && text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

pub fn module_name(name: &str) -> String {
    let mut result = String::with_capacity(name.len());
    let mut previous_is_lowercase = false;
    let mut characters = name.chars().peekable();
    while let Some(character) = characters.next() {
        if character.is_ascii_uppercase()
            && !result.is_empty()
            && (previous_is_lowercase || characters.peek().is_some_and(char::is_ascii_lowercase))
        {
            result.push('_');
        }
        previous_is_lowercase = character.is_ascii_lowercase();
        result.push(character.to_ascii_lowercase());
    }
    result
}

pub fn wrapper_host_class(implemented_name: &str) -> String {
    let stem = module_name(implemented_name).to_ascii_uppercase();
    format!("{stem}_WRAPPER_HOST_CLASS")
}

pub fn module_path(path: &str) -> String {
    let namespace = path.split('/').next().unwrap();
    let namespace = match namespace {
        "WebIDL" => "webidl".to_owned(),
        _ => module_name(namespace),
    };
    let file = path.rsplit('/').next().unwrap();
    let stem = match file.strip_suffix(".idl").unwrap_or(file) {
        "HTMLIFrameElement" => "html_iframe_element".to_owned(),
        name => module_name(name),
    };
    format!("crate::{namespace}::{stem}")
}

pub fn definition_path(name: &str, path: &str) -> String {
    format!("{}::{name}", module_path(path))
}

pub fn rust_identifier(name: &str) -> String {
    let identifier = module_name(name).replace('-', "_");
    match identifier.as_str() {
        "self" | "crate" | "super" => format!("{identifier}_"),
        "as" | "async" | "await" | "break" | "const" | "continue" | "dyn" | "else" | "enum" | "extern" | "false"
        | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "match" | "mod" | "move" | "mut" | "pub" | "ref"
        | "return" | "static" | "struct" | "trait" | "true" | "type" | "unsafe" | "use" | "where" | "while"
        | "abstract" | "become" | "box" | "do" | "final" | "gen" | "macro" | "override" | "priv" | "try" | "typeof"
        | "unsized" | "virtual" | "yield" => format!("r#{identifier}"),
        _ => identifier,
    }
}

pub fn local_name(name: &str) -> String {
    format!("idl_{}", rust_identifier(name).trim_start_matches("r#"))
}

pub fn enumeration_variant(value: &str) -> Result<String, String> {
    if !value
        .bytes()
        .all(|byte| matches!(byte, b' '..=b'~') && !matches!(byte, b'"' | b'\\'))
    {
        return Err(format!("invalid Rust enumeration value {value:?}"));
    }

    let mut variant = String::new();
    for (index, segment) in value.split('/').enumerate() {
        let mut words = segment
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .peekable();
        if words.peek().is_some() && index != 0 {
            variant.push('_');
        }
        for word in words {
            variant.push(word.as_bytes()[0].to_ascii_uppercase() as char);
            variant.push_str(&word[1..]);
        }
    }
    if variant.is_empty() {
        return Ok("Empty".to_owned());
    }
    if variant.starts_with(|ch: char| ch.is_ascii_digit()) {
        variant.insert(0, '_');
    }
    if variant == "Self"
        || variant
            .strip_prefix('_')
            .is_some_and(|s| !s.starts_with(|ch: char| ch.is_ascii_digit()))
    {
        return Err(format!("invalid Rust enumeration variant {variant:?} for {value:?}"));
    }
    Ok(variant)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acronym_and_number_boundaries() {
        assert_eq!(module_name("TextEncoder"), "text_encoder");
        assert_eq!(module_name("XMLHttpRequest"), "xml_http_request");
        assert_eq!(module_name("CanvasRenderingContext2D"), "canvas_rendering_context2d");
        assert_eq!(module_name("WebGL2RenderingContext"), "web_gl2_rendering_context");
        assert_eq!(wrapper_host_class("URL"), "URL_WRAPPER_HOST_CLASS");
    }

    #[test]
    fn paths_follow_the_declaring_file() {
        assert_eq!(
            definition_path("DOMException", "WebIDL/DOMException.idl"),
            "crate::webidl::dom_exception::DOMException"
        );
        assert_eq!(
            definition_path("TextEncoderEncodeIntoResult", "Encoding/TextEncoder.idl"),
            "crate::encoding::text_encoder::TextEncoderEncodeIntoResult"
        );
        assert_eq!(module_path("HTML/Canvas/CanvasPath.idl"), "crate::html::canvas_path");
        assert_eq!(
            module_path("HTML/HTMLIFrameElement.idl"),
            "crate::html::html_iframe_element"
        );
    }

    #[test]
    fn identifiers_and_locals() {
        assert_eq!(rust_identifier("type"), "r#type");
        assert_eq!(rust_identifier("Self"), "self_");
        assert_eq!(rust_identifier("align-self"), "align_self");
        assert_eq!(local_name("type"), "idl_type");
        assert_eq!(local_name("self"), "idl_self_");
    }

    #[test]
    fn enum_variants() {
        assert_eq!(enumeration_variant("").unwrap(), "Empty");
        assert_eq!(enumeration_variant("2d").unwrap(), "_2d");
        assert_eq!(enumeration_variant("image/svg+xml").unwrap(), "Image_SvgXml");
        assert_eq!(enumeration_variant("a-rate").unwrap(), "ARate");
        assert!(enumeration_variant("self").is_err());
        assert!(enumeration_variant("α").is_err());
    }
}
