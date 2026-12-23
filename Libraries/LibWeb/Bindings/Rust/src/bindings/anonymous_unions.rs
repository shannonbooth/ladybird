/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(unused_imports, reason = "only the active bindings use their union types")]

pub(crate) use crate::animations::animatable::UnrestrictedDoubleOrKeyframeAnimationOptions;
pub(crate) use crate::animations::animation_effect::{
    UnrestrictedDoubleOrCSSNumericValueOrDOMString, UnrestrictedDoubleOrDOMString,
};
pub(crate) use crate::animations::keyframe_effect::UnrestrictedDoubleOrKeyframeEffectOptions;
pub(crate) use crate::animations::view_timeline::{
    CSSNumericValueOrCSSKeywordValueOrDOMString, DOMStringOrCSSNumericValueOrCSSKeywordValueOrDOMStringSequence,
};
pub(crate) use crate::bindings::conversions::DOMStringOrDOMStringSequence;
pub(crate) use crate::bindings::dom_node::NodeOrDOMString;
pub(crate) use crate::clipboard::clipboard_item::DOMStringOrBlob;
pub(crate) use crate::crypto::subtle_crypto::{ArrayBufferOrJsonWebKey, CryptoKeyOrCryptoKeyPair};
pub(crate) use crate::css::css_style_sheet::MediaListOrDOMString;
pub(crate) use crate::css::font_face::DOMStringOrBufferSource;
pub(crate) use crate::css::style_property_map::CSSStyleValueOrUSVString;
pub(crate) use crate::dom::document::{
    BooleanOrImportNodeOptions, DOMStringOrElementCreationOptions, ParseHTMLUnsafeOptionsOrTrustedHTMLParserOptions,
};
pub(crate) use crate::dom::element::{BooleanOrScrollIntoViewOptions, TrustedTypeOrDOMString};
pub(crate) use crate::dom::event_target::{AddEventListenerOptionsOrBoolean, EventListenerOptionsOrBoolean};
pub(crate) use crate::domurl::url::BlobOrMediaSource;
pub(crate) use crate::domurl::url_search_params::USVStringSequenceSequenceOrUSVStringUSVStringRecordOrUSVString;
pub(crate) use crate::file_api::file_reader::DOMStringOrArrayBuffer;
pub(crate) use crate::geometry::dom_matrix_read_only::DOMStringOrUnrestrictedDoubleSequence;
pub(crate) use crate::high_resolution_time::performance::DOMStringOrPerformanceMeasureOptions;
pub(crate) use crate::html::canvas_fill_stroke_styles::DOMStringOrCanvasGradientOrCanvasPattern;
pub(crate) use crate::html::canvas_path::{
    UnrestrictedDoubleOrDOMPointInit, UnrestrictedDoubleOrDOMPointInitOrUnrestrictedDoubleOrDOMPointInitSequence,
};
pub(crate) use crate::html::element_internals::FileOrUSVStringOrFormData;
pub(crate) use crate::html::html_all_collection::HTMLCollectionOrElement;
pub(crate) use crate::html::html_element::{BooleanOrUnrestrictedDoubleOrDOMString, TogglePopoverOptionsOrBoolean};
pub(crate) use crate::html::html_form_controls_collection::RadioNodeListOrElement;
pub(crate) use crate::html::path2d::Path2DOrDOMString;
pub(crate) use crate::html::sanitizer::{
    SanitizerConfigOrSanitizerPresets, SanitizerOrSanitizerConfigOrSanitizerPresets,
};
pub(crate) use crate::html::shared_worker::DOMStringOrSharedWorkerOptions;
pub(crate) use crate::html::track_event::VideoTrackOrAudioTrackOrTextTrack;
pub(crate) use crate::indexed_db::idb_cursor::IDBObjectStoreOrIDBIndex;
pub(crate) use crate::indexed_db::idb_request::IDBObjectStoreOrIDBIndexOrIDBCursor;
pub(crate) use crate::intersection_observer::intersection_observer::DoubleOrDoubleSequence;
pub(crate) use crate::media_capture::media_stream_constraints::{BooleanOrDOMString, BooleanOrMediaTrackConstraints};
pub(crate) use crate::service_worker::extendable_message_event::ClientOrServiceWorkerOrMessagePort;
pub(crate) use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
pub(crate) use crate::trusted_types::trusted_html_parser_options::SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions;
pub(crate) use crate::trusted_types::trusted_script::TrustedScriptOrDOMString;
pub(crate) use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
pub(crate) use crate::user_timing::performance_measure::DOMStringOrDouble;
pub(crate) use crate::web_audio::audio_context::AudioContextLatencyCategoryOrDouble;
pub(crate) use crate::web_gl::web_gl_rendering_context_base::HTMLCanvasElementOrOffscreenCanvas;
pub(crate) use crate::web_rtc::rtc_data_channel::USVStringOrBlobOrBufferSource;
pub(crate) use crate::web_rtc::rtc_peer_connection::MediaStreamTrackOrDOMString;
pub(crate) use crate::xhr::xml_http_request::DocumentOrXMLHttpRequestBodyInit;
