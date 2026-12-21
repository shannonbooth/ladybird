/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/ChildFrameOriginNonce.h>

static Web::HTML::ChildFrameOriginSeed counting_seed()
{
    Web::HTML::ChildFrameOriginSeed seed;
    for (size_t i = 0; i < seed.size(); ++i)
        seed[i] = static_cast<u8>(i);
    return seed;
}

// The UI process and the WebContent process derive the nonce separately, so the derivation must never change without
// both changing together. The expected value is HMAC-SHA-256(seed, label || namespace ID || local ID) as computed by
// another implementation, cut to 16 bytes.
TEST_CASE(derivation_matches_a_known_vector)
{
    URL::Origin::OpaqueData::Nonce expected { 0xa2, 0x2f, 0xfd, 0x34, 0x44, 0xa9, 0xc1, 0xc5, 0x69, 0x24, 0x4e, 0x8d, 0xda, 0x32, 0xd5, 0xb8 };
    EXPECT(Web::HTML::derive_child_frame_origin_nonce(counting_seed(), { .namespace_id = 3, .local_id = 7 }) == expected);

    URL::Origin::OpaqueData::Nonce expected_for_first_ids { 0x89, 0x59, 0x47, 0x86, 0xcc, 0x28, 0x3d, 0x6a, 0xdd, 0x74, 0x98, 0xd7, 0x4d, 0x0a, 0x6f, 0x0e };
    EXPECT(Web::HTML::derive_child_frame_origin_nonce(counting_seed(), { .namespace_id = 1, .local_id = 1 }) == expected_for_first_ids);
}

TEST_CASE(derivation_is_deterministic_and_separates_seeds_and_ids)
{
    auto seed = Web::HTML::generate_child_frame_origin_seed();
    Web::HTML::CrossProcessId id { .namespace_id = 5, .local_id = 9 };
    auto nonce = Web::HTML::derive_child_frame_origin_nonce(seed, id);
    EXPECT(Web::HTML::derive_child_frame_origin_nonce(seed, id) == nonce);

    EXPECT(Web::HTML::derive_child_frame_origin_nonce(Web::HTML::generate_child_frame_origin_seed(), id) != nonce);
    EXPECT(Web::HTML::derive_child_frame_origin_nonce(seed, { .namespace_id = 5, .local_id = 10 }) != nonce);
    EXPECT(Web::HTML::derive_child_frame_origin_nonce(seed, { .namespace_id = 6, .local_id = 9 }) != nonce);
    // The two IDs are encoded at fixed widths, so swapping them gives another message.
    EXPECT(Web::HTML::derive_child_frame_origin_nonce(seed, { .namespace_id = 9, .local_id = 5 }) != nonce);
}

TEST_CASE(seeds_are_random)
{
    EXPECT(Web::HTML::generate_child_frame_origin_seed() != Web::HTML::generate_child_frame_origin_seed());
}
