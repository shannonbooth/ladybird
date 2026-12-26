/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <LibGC/Ptr.h>
#include <LibURL/URL.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

struct JavaScriptURLResponse {
    GC::Ref<Fetch::Infrastructure::ResponseView> response;
    NonnullRefPtr<PolicyContainer> policy_container;
    Optional<URL::URL> about_base_url;
};

}
