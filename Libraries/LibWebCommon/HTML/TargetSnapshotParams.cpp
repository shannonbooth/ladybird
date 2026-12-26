/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/TargetSnapshotParams.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::TargetSnapshotParams const& params)
{
    TRY(encoder.encode(params.sandboxing_flags));
    TRY(encoder.encode(params.iframe_element_referrer_policy));
    return {};
}

template<>
ErrorOr<Web::HTML::TargetSnapshotParams> decode(Decoder& decoder)
{
    return Web::HTML::TargetSnapshotParams {
        .sandboxing_flags = TRY(decoder.decode<Web::HTML::SandboxingFlagSet>()),
        .iframe_element_referrer_policy = TRY(decoder.decode<Web::ReferrerPolicy::ReferrerPolicy>()),
    };
}

}
