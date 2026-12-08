/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOMImplementation, https://dom.spec.whatwg.org/#interface-domimplementation

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Utf16View};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;

use super::document::{
    CppDocument, DOMStringOrElementCreationOptions, ElementCreationOptions, create_an_element, set_content_type,
    set_origin_to_that_of,
};
use super::node::node_of;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, HTMLElementLocalName, check_validity, create_an_html_element, dom_exception};
use crate::bindings::interface::{Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, MustNotThrow, WebIdlResult};
use crate::trusted_types::trusted_type_policy_factory::{HTML_NAMESPACE, SVG_NAMESPACE};

unsafe extern "C" {
    fn web_dom_implementation_new_xml_document(associated_document: *mut c_void) -> *mut c_void;
    fn web_dom_implementation_new_html_document(associated_document: *mut c_void) -> *mut c_void;
}

// https://dom.spec.whatwg.org/#interface-domimplementation
#[derive(Trace)]
pub(crate) struct DOMImplementation {
    document: CppDocument,
}

impl Wrappable for DOMImplementation {}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_dom_implementation_create(document: &LentCppCell<cpp_class::Document>) -> *mut c_void {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    cell_into_abi(allocate(vm, |_| DOMImplementation { document }))
}

/// Appends `node` to `parent`. https://dom.spec.whatwg.org/#concept-node-append
fn append(node: DomNode, parent: DomNode) -> WebIdlResult<()> {
    // To append a node to a parent, pre-insert node into parent before null.
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    check_validity(unsafe { dom_bindings::pre_insert(parent.cell(), node.cell(), None) })
}

impl DOMImplementation {
    /// The associated document of this.
    fn associated_document(&self) -> DomNode {
        // SAFETY: This keeps its associated document alive.
        unsafe { DomNode::from_ptr(self.document.as_ptr()) }.expect("a DOMImplementation has an associated document")
    }

    /// https://dom.spec.whatwg.org/#dom-domimplementation-createdocumenttype
    pub(crate) fn create_document_type(
        &self,
        _: &mut CallContext,
        name: Utf16String,
        public_id: Utf16String,
        system_id: Utf16String,
    ) -> WebIdlResult<DomNode> {
        let associated_document = self.associated_document();
        // SAFETY: The document is live, and the bindings run on the main thread.
        match unsafe { dom_bindings::create_document_type(associated_document.cell(), &name, public_id, system_id) } {
            Some(doctype) => Ok(node_of(doctype)),
            None => Err(dom_exception("InvalidCharacterError", "Invalid doctype name")),
        }
    }

    /// https://dom.spec.whatwg.org/#dom-domimplementation-createdocument
    pub(crate) fn create_document(
        &self,
        _: &mut CallContext,
        namespace: Option<Utf16String>,
        qualified_name: Utf16String,
        doctype: Option<CppInterface>,
    ) -> WebIdlResult<DomNode> {
        // 1. Let document be a new XMLDocument.
        // SAFETY: The associated document is live, and LibWeb returns a live XMLDocument.
        let document = unsafe { DomNode::from_ptr(web_dom_implementation_new_xml_document(self.document.as_ptr())) }
            .expect("LibWeb creates an XMLDocument");

        // 2. Let element be null.
        let mut element = None;

        // 3. If qualifiedName is not the empty string, then set element to the result of running the internal createElementNS steps, given document, namespace, qualifiedName, and an empty dictionary.
        if !qualified_name.is_empty() {
            let empty_dictionary = DOMStringOrElementCreationOptions::ElementCreationOptions(ElementCreationOptions {
                custom_element_registry: None,
                is: None,
            });
            element = Some(create_an_element(
                &document,
                Some(namespace.as_ref()),
                &qualified_name,
                &empty_dictionary,
            )?);
        }

        // 4. If doctype is non-null, append doctype to document.
        if let Some(doctype) = doctype {
            let doctype = DomNode::of_wrapper(&doctype.wrapper(), NodeClassId::DocumentType)
                .expect("the bindings converted the value to a DocumentType");
            append(doctype, document)?;
        }

        // 5. If element is non-null, append element to document.
        if let Some(element) = element {
            append(element, document)?;
        }

        // 6. document’s origin is this’s associated document’s origin.
        set_origin_to_that_of(&document, &self.associated_document());

        // 7. document’s content type is determined by namespace:
        let namespace = namespace.as_ref().map(Utf16View::of_string);
        let content_type = if namespace.is_some_and(|namespace| namespace == HTML_NAMESPACE) {
            // -> HTML namespace
            "application/xhtml+xml"
        } else if namespace.is_some_and(|namespace| namespace == SVG_NAMESPACE) {
            // -> SVG namespace
            "image/svg+xml"
        } else {
            // -> Any other namespace
            "application/xml"
        };
        set_content_type(&document, content_type);

        // 8. Return document.
        Ok(document)
    }

    /// https://dom.spec.whatwg.org/#dom-domimplementation-createhtmldocument
    pub(crate) fn create_html_document(
        &self,
        _: &mut CallContext,
        title: Option<Utf16String>,
    ) -> WebIdlResult<DomNode> {
        // 1. Let doc be a new document that is an HTML document.
        // SAFETY: The associated document is live, and LibWeb returns a live HTMLDocument.
        let doc = unsafe { DomNode::from_ptr(web_dom_implementation_new_html_document(self.document.as_ptr())) }
            .expect("LibWeb creates an HTMLDocument");

        // 2. Set doc’s content type to "text/html".
        set_content_type(&doc, "text/html");

        // 3. Append a new doctype, with "html" as its name and with its node document set to doc, to doc.
        // SAFETY: The document is live, and the bindings run on the main thread.
        let doctype = unsafe {
            dom_bindings::create_document_type(
                doc.cell(),
                &Utf16String::from_utf8("html"),
                Utf16String::default(),
                Utf16String::default(),
            )
        }
        .expect("html is a valid doctype name");
        append(node_of(doctype), doc).must();

        // 4. Append the result of creating an element given doc, "html", and the HTML namespace, to doc.
        let html_element = create_an_html_element(doc, HTMLElementLocalName::Html);
        append(html_element, doc).must();

        // 5. Append the result of creating an element given doc, "head", and the HTML namespace, to the html element created earlier.
        let head_element = create_an_html_element(doc, HTMLElementLocalName::Head);
        append(head_element, html_element).must();

        // 6. If title is given:
        if let Some(title) = title {
            // 1. Append the result of creating an element given doc, "title", and the HTML namespace, to the head element created earlier.
            let title_element = create_an_html_element(doc, HTMLElementLocalName::Title);
            append(title_element, head_element).must();

            // 2. Append a new Text node, with its data set to title (which could be the empty string) and its node document set to doc, to the title element created earlier.
            // SAFETY: The document is live, and the bindings run on the main thread.
            let text_node = node_of(unsafe { dom_bindings::create_text_node(doc.cell(), title) });
            append(text_node, title_element).must();
        }

        // 7. Append the result of creating an element given doc, "body", and the HTML namespace, to the html element created earlier.
        let body_element = create_an_html_element(doc, HTMLElementLocalName::Body);
        append(body_element, html_element).must();

        // 8. doc’s origin is this’s associated document’s origin.
        set_origin_to_that_of(&doc, &self.associated_document());

        // 9. Return doc.
        Ok(doc)
    }

    /// https://dom.spec.whatwg.org/#dom-domimplementation-hasfeature
    pub(crate) fn has_feature(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        // The hasFeature() method steps are to return true.
        Ok(true)
    }
}
