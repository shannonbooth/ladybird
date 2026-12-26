/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibURL/URL.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

struct JavaScriptURLResponse {
    Utf16String navigation_id;
    CrossProcessId document_id;
    CrossProcessId active_document_id;
    GC::Ref<Window> window;
    GC::Ref<Fetch::Infrastructure::ResponseView> response;
    NonnullRefPtr<PolicyContainer> policy_container;
    Optional<URL::URL> about_base_url;
};

}
