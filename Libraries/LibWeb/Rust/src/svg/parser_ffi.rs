/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_tokenizer::TokenizerInput;
use crate::css::ffi_support::FfiUtf16View;
use libweb_svg_parser::attribute_parser::parse_svg_transform_matrix;
use libweb_svg_parser::parse_path;
use std::ffi::c_void;

/// The matrix [a b c d e f] that a transform list gives.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiSvgTransformMatrix {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

/// The units of `view`, or none for a view that names both or neither kind of storage.
fn svg_input(view: FfiUtf16View<'_>) -> Option<ak::Utf16StringUnits<'_>> {
    Some(match view.units()? {
        TokenizerInput::Latin1(units) => ak::Utf16StringUnits::Latin1(units),
        TokenizerInput::Utf16(units) => ak::Utf16StringUnits::Utf16(units),
    })
}

/// Writes the matrix that the transform list of a ‘transform’ value gives into `matrix`, and returns whether the value
/// is a valid transform list.
#[unsafe(no_mangle)]
pub extern "C" fn rust_parse_svg_transform_matrix(input: FfiUtf16View<'_>, matrix: &mut FfiSvgTransformMatrix) -> bool {
    let Some(transform) = svg_input(input).and_then(parse_svg_transform_matrix) else {
        return false;
    };
    let [a, b, c, d, e, f] = transform.values;
    *matrix = FfiSvgTransformMatrix { a, b, c, d, e, f };
    true
}

/// Parse an SVG d attribute directly into the same value as CSS path(), with SVG error recovery.
#[unsafe(no_mangle)]
pub extern "C" fn rust_parse_svg_path_presentation_attribute(input: FfiUtf16View<'_>) -> *const c_void {
    use crate::css::parser::positions_shapes_parser::path_value;
    use crate::css::style_value_arc::StyleValueArc;

    let value = svg_input(input)
        .and_then(|input| parse_path(input, true))
        .and_then(|path| path_value(path, 0));
    value.map_or(std::ptr::null(), |value| {
        StyleValueArc::into_raw(StyleValueArc::new(value)).cast()
    })
}
