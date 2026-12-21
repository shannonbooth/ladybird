/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <AK/Random.h>
#include <LibCrypto/Authentication/HMAC.h>
#include <LibWebCommon/HTML/ChildFrameOriginNonce.h>

namespace Web::HTML {

// Kept apart from any other use of the seed by this label. A change to the derivation takes a new label.
static constexpr auto child_frame_origin_nonce_label = "ladybird child initial about:blank opaque origin nonce v1"sv;

ChildFrameOriginSeed generate_child_frame_origin_seed()
{
    return get_random<ChildFrameOriginSeed>();
}

URL::Origin::OpaqueData::Nonce derive_child_frame_origin_nonce(ChildFrameOriginSeed const& seed, CrossProcessId document_id)
{
    // The first 16 bytes of HMAC-SHA-256(seed, label || namespace ID || local ID), with both IDs as 8 big-endian bytes.
    Array<u8, child_frame_origin_nonce_label.length() + 2 * sizeof(u64)> message {};
    child_frame_origin_nonce_label.bytes().copy_to(message.span());
    auto namespace_id = AK::convert_between_host_and_big_endian(document_id.namespace_id);
    auto local_id = AK::convert_between_host_and_big_endian(document_id.local_id);
    ReadonlyBytes { &namespace_id, sizeof(namespace_id) }.copy_to(message.span().slice(child_frame_origin_nonce_label.length()));
    ReadonlyBytes { &local_id, sizeof(local_id) }.copy_to(message.span().slice(child_frame_origin_nonce_label.length() + sizeof(u64)));

    auto mac = MUST(Crypto::Authentication::hmac(Crypto::Hash::HashKind::SHA256, seed.span(), message.span()));

    URL::Origin::OpaqueData::Nonce nonce;
    mac.bytes().trim(nonce.size()).copy_to(nonce.span());
    return nonce;
}

}
