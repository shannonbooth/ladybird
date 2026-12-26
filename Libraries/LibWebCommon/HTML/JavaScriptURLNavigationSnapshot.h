/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/HoldsNoCellEdges.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/TargetSnapshotParams.h>

namespace Web::HTML {

struct JavaScriptURLNavigationSnapshot {
    CrossProcessId active_document_id;
    TargetSnapshotParams target_snapshot_params;
    SandboxingFlagSet iframe_sandboxing_flags {};

    bool allows_evaluation() const { return !has_flag(iframe_sandboxing_flags, SandboxingFlagSet::SandboxedOrigin); }
    bool operator==(JavaScriptURLNavigationSnapshot const&) const = default;
};

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::JavaScriptURLNavigationSnapshot const&);
template<>
WEBCOMMON_API ErrorOr<Web::HTML::JavaScriptURLNavigationSnapshot> decode(Decoder&);

}

GC_UNTRACED_CAPTURE(Web::HTML::JavaScriptURLNavigationSnapshot);
