/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLDocument.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/XML/XMLDocumentBuilder.h>
#include <LibXML/Parser/Parser.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/dom_parser.rs.
DOM::Document* web_html_dom_parser_new_document(DOM::Document* associated_document, bool is_html);
void web_html_dom_parser_parse_html(DOM::Document*, FlatPtr string);
bool web_html_dom_parser_parse_xml(DOM::Document*, FlatPtr string);
}

// A new Document whose URL is that of the associated document, as parseFromString() makes it.
DOM::Document* web_html_dom_parser_new_document(DOM::Document* associated_document, bool is_html)
{
    if (is_html) {
        auto document = HTMLDocument::create(associated_document->page(), associated_document->relevant_global_event_target(), associated_document->url());
        document->set_document_type(DOM::Document::Type::HTML);
        return document.ptr();
    }
    auto document = DOM::Document::create(associated_document->page(), associated_document->relevant_global_event_target(), associated_document->url());
    document->set_document_type(DOM::Document::Type::XML);
    return document.ptr();
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#parse-html-from-a-string
void web_html_dom_parser_parse_html(DOM::Document* document, FlatPtr string)
{
    auto const compliant_string = Utf16String::from_raw(string);
    document->parse_html_from_a_string(compliant_string.utf16_view());
}

// Parses the string into the document with an XML parser with XML scripting support disabled, and answers whether the
// string was well-formed.
bool web_html_dom_parser_parse_xml(DOM::Document* document, FlatPtr string)
{
    auto const utf8_string = Utf16String::from_raw(string).to_utf8_but_should_be_ported_to_utf16();
    XML::Parser parser(utf8_string, { .preserve_comments = true, .resolve_named_html_entity = resolve_named_html_entity });
    XMLDocumentBuilder builder { *document, XMLScriptingSupport::Disabled };
    auto result = parser.parse_with_listener(builder);
    if (!result.is_error() && !builder.has_error())
        return true;

    // NOTE: The XML parsing can produce nodes before it hits an error, just remove them.
    document->remove_all_children(true);
    return false;
}

}
