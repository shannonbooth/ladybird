/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

namespace Web::HTML {

// The secret from which a WebContent process and the UI process both derive the nonces of the new opaque origins of
// that process's sandboxed child frames. The UI process makes one for each process, and gives it as it initializes the
// process.
using ChildFrameOriginSeed = Array<u8, 32>;

WEBCOMMON_API ChildFrameOriginSeed generate_child_frame_origin_seed();

// The nonce of the new opaque origin of the initial about:blank document, with the ID document_id, of a child navigable
// created by the process given seed. Each document ID gives a different nonce, none of which can be told without seed.
// NB: The UI process adopts a new opaque origin that a process created before the UI process heard of it only if its
//     nonce is the one derived here. So any such origin must have its nonce derived here, and be reported to the UI
//     process with the ID of its document. Every other origin a process creates has a random nonce.
WEBCOMMON_API URL::Origin::OpaqueData::Nonce derive_child_frame_origin_nonce(ChildFrameOriginSeed const& seed, CrossProcessId document_id);

}
