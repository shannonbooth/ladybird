/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/JavaScriptURLNavigationSnapshot.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::JavaScriptURLNavigationSnapshot const& snapshot)
{
    TRY(encoder.encode(snapshot.active_document_id));
    TRY(encoder.encode(snapshot.target_snapshot_params));
    TRY(encoder.encode(snapshot.iframe_sandboxing_flags));
    return {};
}

template<>
ErrorOr<Web::HTML::JavaScriptURLNavigationSnapshot> decode(Decoder& decoder)
{
    return Web::HTML::JavaScriptURLNavigationSnapshot {
        .active_document_id = TRY(decoder.decode<Web::HTML::CrossProcessId>()),
        .target_snapshot_params = TRY(decoder.decode<Web::HTML::TargetSnapshotParams>()),
        .iframe_sandboxing_flags = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
    };
}

}
