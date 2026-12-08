/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOMParser, https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparser

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace};
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::dom_node::{DomNode, check_validity};
use crate::bindings::global_object::realm_window_associated_document;
use crate::bindings::interface::Wrappable;
use crate::bindings::{CallContext, MustNotThrow, WebIdlResult};
use crate::dom::document::{
    DOMStringOrElementCreationOptions, ElementCreationOptions, create_an_element, set_content_type,
    set_origin_to_that_of,
};
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

unsafe extern "C" {
    fn web_html_dom_parser_new_document(associated_document: *mut c_void, is_html: bool) -> *mut c_void;
    fn web_html_dom_parser_parse_html(document: *mut c_void, string: usize);
    fn web_html_dom_parser_parse_xml(document: *mut c_void, string: usize) -> bool;
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparsersupportedtype
#[derive(Clone, Copy, PartialEq, Eq)]
#[expect(
    non_camel_case_types,
    reason = "the bindings name the variants of the values as C++ does"
)]
pub(crate) enum DOMParserSupportedType {
    Text_Html,
    Text_Xml,
    Application_Xml,
    Application_XhtmlXml,
    Image_SvgXml,
}

impl DOMParserSupportedType {
    fn as_str(self) -> &'static str {
        match self {
            Self::Text_Html => "text/html",
            Self::Text_Xml => "text/xml",
            Self::Application_Xml => "application/xml",
            Self::Application_XhtmlXml => "application/xhtml+xml",
            Self::Image_SvgXml => "image/svg+xml",
        }
    }
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#domparser
#[derive(Trace)]
pub(crate) struct DOMParser {
    realm: Gc<Realm>,
}

impl Wrappable for DOMParser {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }
}

impl DOMParser {
    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-domparser-constructor
    pub(crate) fn construct(cx: &mut CallContext) -> WebIdlResult<Self> {
        // The new DOMParser() constructor steps are to do nothing.
        Ok(Self { realm: cx.realm() })
    }

    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-domparser-parsefromstring
    pub(crate) fn parse_from_string(
        &self,
        cx: &mut CallContext,
        string: TrustedHTMLOrDOMString,
        r#type: DOMParserSupportedType,
    ) -> WebIdlResult<DomNode> {
        // 1. Let compliantString be the result of invoking the Get Trusted Type compliant string algorithm with
        //    TrustedHTML, this's relevant global object, string, "DOMParser parseFromString", and "script".
        let compliant_string = get_trusted_type_compliant_string(
            cx.vm(),
            TrustedTypeName::TrustedHTML,
            self.realm.global_object(),
            &TrustedTypeOrString::from(string),
            &Utf16String::from_utf8("DOMParser parseFromString"),
            &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
        )?;

        // 2. Let document be a new Document, whose content type is type and URL is this's relevant global object's associated Document's URL.
        let associated_document = realm_window_associated_document(self.realm);
        let is_html = r#type == DOMParserSupportedType::Text_Html;
        // SAFETY: The associated Document is live, and LibWeb returns a live Document.
        let document = unsafe { DomNode::from_ptr(web_html_dom_parser_new_document(associated_document, is_html)) }
            .expect("LibWeb creates a Document");
        set_content_type(&document, r#type.as_str());

        // 3. Switch on type:
        if is_html {
            // -> "text/html"
            // 1. Parse HTML from a string given document and compliantString.
            // SAFETY: The document is live, and the string is lent for the call.
            unsafe { web_html_dom_parser_parse_html(document.as_ptr(), compliant_string.raw_identity()) };
        } else {
            // -> Otherwise
            // 1. Create an XML parser parser, associated with document, and with XML scripting support disabled.
            // 2. Parse compliantString using parser.
            // SAFETY: The document is live, and the string is lent for the call.
            let is_well_formed =
                unsafe { web_html_dom_parser_parse_xml(document.as_ptr(), compliant_string.raw_identity()) };

            // 3. If the previous step resulted in an XML well-formedness or XML namespace well-formedness error, then:
            if !is_well_formed {
                // 1. Assert: document has no child nodes.
                // SAFETY: The document is live, and the bindings run on the main thread.
                assert_eq!(unsafe { dom_bindings::child_count(document.cell()) }, 0);

                // 2. Let root be the result of creating an element given document, "parsererror", and "http://www.mozilla.org/newlayout/xml/parsererror.xml".
                // NB: The internal createElementNS steps create the element as creating an element does, since no
                //     custom element is in this namespace.
                let no_options = DOMStringOrElementCreationOptions::ElementCreationOptions(ElementCreationOptions {
                    custom_element_registry: None,
                    is: None,
                });
                let parse_error_namespace =
                    Utf16String::from_utf8("http://www.mozilla.org/newlayout/xml/parsererror.xml");
                let root = create_an_element(
                    &document,
                    Some(Some(&parse_error_namespace)),
                    &Utf16String::from_utf8("parsererror"),
                    &no_options,
                )
                .must();

                // FIXME: 3. Optionally, add attributes or children to root to describe the nature of the parsing error.

                // 4. Append root to document.
                // SAFETY: The nodes are live, and the bindings run on the main thread.
                check_validity(unsafe { dom_bindings::pre_insert(document.cell(), root.cell(), None) }).must();
            }
        }

        // AD-HOC: Setting the origin to match that of the associated document matches the behavior of existing browsers
        //         and avoids a crash, since we expect the origin to always be set.
        // Spec issue: https://github.com/whatwg/html/issues/11429
        // SAFETY: LibWeb returns the live associated Document of the Window.
        let associated_document =
            unsafe { DomNode::from_ptr(associated_document) }.expect("a Window has an associated Document");
        set_origin_to_that_of(&document, &associated_document);

        // 4. Return document.
        Ok(document)
    }
}
