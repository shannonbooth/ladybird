/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/Permissions/Permissions.h>

namespace Web::Permissions {

static Optional<PermissionName> parse_permission_name(auto name)
{
    for (auto permission : PERMISSION_NAMES) {
        if (name == to_string(permission))
            return permission;
    }
    return {};
}

Optional<PermissionName> permission_name_from_string(StringView name)
{
    return parse_permission_name(name);
}

Optional<PermissionName> permission_name_from_string(Utf16View name)
{
    return parse_permission_name(name);
}

StringView to_string(PermissionName name)
{
    switch (name) {
    case PermissionName::Camera:
        return "camera"sv;
    case PermissionName::Geolocation:
        return "geolocation"sv;
    case PermissionName::Microphone:
        return "microphone"sv;
    case PermissionName::Notifications:
        return "notifications"sv;
    }
    VERIFY_NOT_REACHED();
}

Optional<PermissionsPolicy::PolicyControlledFeature> policy_controlled_feature_for(PermissionName name)
{
    switch (name) {
    case PermissionName::Camera:
        return PermissionsPolicy::PolicyControlledFeature::Camera;
    case PermissionName::Geolocation:
        return PermissionsPolicy::PolicyControlledFeature::Geolocation;
    case PermissionName::Microphone:
        return PermissionsPolicy::PolicyControlledFeature::Microphone;
    case PermissionName::Notifications:
        // Notifications is a powerful feature, but not a policy-controlled one.
        return {};
    }
    VERIFY_NOT_REACHED();
}

}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::Permissions::PermissionSnapshotEntry const& entry)
{
    TRY(encoder.encode(entry.top_level_origin));
    TRY(encoder.encode(entry.name));
    TRY(encoder.encode(entry.state));
    return {};
}

template<>
ErrorOr<Web::Permissions::PermissionSnapshotEntry> IPC::decode(Decoder& decoder)
{
    auto top_level_origin = TRY(decoder.decode<URL::Origin>());
    auto name = TRY(decoder.decode<Web::Permissions::PermissionName>());
    auto state = TRY(decoder.decode<Web::Permissions::EffectiveState>());
    return Web::Permissions::PermissionSnapshotEntry { move(top_level_origin), name, state };
}

template<>
ErrorOr<void> IPC::encode(Encoder& encoder, Web::Permissions::PermissionSnapshot const& snapshot)
{
    TRY(encoder.encode(snapshot.revision));
    TRY(encoder.encode(snapshot.origins));
    TRY(encoder.encode(snapshot.entries));
    TRY(encoder.encode(snapshot.camera_default));
    TRY(encoder.encode(snapshot.geolocation_default));
    TRY(encoder.encode(snapshot.microphone_default));
    TRY(encoder.encode(snapshot.notifications_default));
    return {};
}

template<>
ErrorOr<Web::Permissions::PermissionSnapshot> IPC::decode(Decoder& decoder)
{
    auto revision = TRY(decoder.decode<u64>());
    auto origins = TRY(decoder.decode<Vector<URL::Origin>>());
    auto entries = TRY(decoder.decode<Vector<Web::Permissions::PermissionSnapshotEntry>>());
    auto camera_default = TRY(decoder.decode<Web::Permissions::EffectiveState>());
    auto geolocation_default = TRY(decoder.decode<Web::Permissions::EffectiveState>());
    auto microphone_default = TRY(decoder.decode<Web::Permissions::EffectiveState>());
    auto notifications_default = TRY(decoder.decode<Web::Permissions::EffectiveState>());
    return Web::Permissions::PermissionSnapshot { revision, move(origins), move(entries), camera_default, geolocation_default, microphone_default, notifications_default };
}
