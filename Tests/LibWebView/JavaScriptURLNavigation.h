/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibIPC/Transport.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/WebContentClient.h>

namespace Test {

inline void request_javascript_url_navigation(WebContentClientStub& stub, Web::PageId page_id, WebView::CanonicalNavigable& navigable, Utf16String const& navigation_id, Optional<Web::HTML::JavaScriptURLNavigationSnapshot> snapshot = {})
{
    if (!snapshot.has_value())
        snapshot = navigable.snapshot_javascript_url_navigation();
    auto transport = MUST(IPC::Transport::create_paired());
    auto url = URL::Parser::basic_parse("javascript:'new document'"sv).release_value();
    auto request = make<Messages::WebContentClient::DidRequestJavascriptUrlNavigation>(page_id, navigable.id(), url, navigation_id, *snapshot);
    request->set_request_id(1);
    request->set_reply_poster(IPC::ThreadSafeMessagePoster::create(*transport.local));
    VERIFY(!MUST(stub.handle(move(request))));
}

}
