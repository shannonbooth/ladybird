/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unused_imports, reason = "only the active bindings use their union types")]

pub(crate) use crate::animations::animation_effect::{
    UnrestrictedDoubleOrCSSNumericValueOrDOMString, UnrestrictedDoubleOrDOMString,
};
pub(crate) use crate::bindings::conversions::DOMStringOrDOMStringSequence;
pub(crate) use crate::clipboard::clipboard_item::DOMStringOrBlob;
pub(crate) use crate::crypto::subtle_crypto::{ArrayBufferOrJsonWebKey, CryptoKeyOrCryptoKeyPair};
pub(crate) use crate::css::css_style_sheet::MediaListOrDOMString;
pub(crate) use crate::css::font_face::DOMStringOrBufferSource;
pub(crate) use crate::css::style_property_map::CSSStyleValueOrUSVString;
pub(crate) use crate::domurl::url_search_params::USVStringSequenceSequenceOrUSVStringUSVStringRecordOrUSVString;
pub(crate) use crate::geometry::dom_matrix_read_only::DOMStringOrUnrestrictedDoubleSequence;
pub(crate) use crate::html::canvas_path::{
    UnrestrictedDoubleOrDOMPointInit, UnrestrictedDoubleOrDOMPointInitOrUnrestrictedDoubleOrDOMPointInitSequence,
};
pub(crate) use crate::html::path2d::Path2DOrDOMString;
pub(crate) use crate::html::sanitizer::{
    SanitizerConfigOrSanitizerPresets, SanitizerOrSanitizerConfigOrSanitizerPresets,
};
pub(crate) use crate::media_capture::media_stream_constraints::{BooleanOrDOMString, BooleanOrMediaTrackConstraints};
pub(crate) use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
pub(crate) use crate::trusted_types::trusted_html_parser_options::SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions;
pub(crate) use crate::trusted_types::trusted_script::TrustedScriptOrDOMString;
pub(crate) use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
pub(crate) use crate::user_timing::performance_measure::DOMStringOrDouble;
pub(crate) use crate::web_audio::audio_context::AudioContextLatencyCategoryOrDouble;
