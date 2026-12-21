/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/Random.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/ChildFrameOriginNonce.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

Web::HTML::CrossProcessId next_stub_id()
{
    static u64 s_next_local_id = 1;
    return { .namespace_id = 0xfeed0000, .local_id = s_next_local_id++ };
}

// An ID that the view's process could allocate for a document of its own, far past any it allocates in these tests.
Web::HTML::CrossProcessId document_id_of_process(WebView::HeadlessWebView& view, u64 offset)
{
    auto const& allocator = *view.page().client().cross_process_id_allocator_at_initialization();
    return { .namespace_id = allocator.namespace_id, .local_id = allocator.next_local_id + 1'000'000 + offset };
}

URL::Origin::OpaqueData::Nonce derived_nonce(WebView::HeadlessWebView& view, Web::HTML::CrossProcessId document_id)
{
    return Web::HTML::derive_child_frame_origin_nonce(*view.page().client().child_frame_origin_seed(), document_id);
}

URL::Origin opaque_origin_with_nonce(URL::Origin::OpaqueData::Nonce nonce, URL::Origin::OpaqueData::Type type = URL::Origin::OpaqueData::Type::Standard, Optional<URL::Origin::Tuple> precursor = {})
{
    return URL::Origin { URL::Origin::OpaqueData { .nonce = nonce, .type = type, .precursor = move(precursor) } };
}

// Reports a child frame of the view's top-level document as its process does, and returns the frame's ID.
Web::HTML::CrossProcessId report_child_frame(WebView::HeadlessWebView& view, Web::HTML::CrossProcessId document_id, URL::Origin origin, Web::HTML::SandboxingFlagSet iframe_sandboxing_flag_set)
{
    auto& traversable = view.traversable();
    Web::HTML::PendingSessionHistoryEntryDescriptor initial_history_entry;
    initial_history_entry.url = URL::about_blank();
    initial_history_entry.document_state.id = next_stub_id();
    auto frame_id = next_stub_id();
    auto operation_id = next_stub_id();

    Web::HTML::ReplicatedContainerState container_state;
    container_state.element.iframe_sandboxing_flag_set = iframe_sandboxing_flag_set;

    static_cast<WebContentClientStub&>(view.page().client()).did_create_child_frame(view.page().id(), traversable.id(), traversable.active_document().id(), frame_id, move(container_state), {}, move(initial_history_entry), move(origin), Web::HTML::EnvironmentId::generate(), document_id, operation_id);
    return frame_id;
}

void expect_rejected(WebView::HeadlessWebView& view, StringView what, Function<void()> report)
{
    Optional<WebView::ViewImplementation::WebContentCrashReason> crash_reason;
    view.on_web_content_crashed = [&](auto reason) { crash_reason = reason; };

    report();

    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || crash_reason.has_value(); });
    if (crash_reason != WebView::ViewImplementation::WebContentCrashReason::RejectedIPC) {
        warnln("FAIL: {} was not rejected", what);
        VERIFY_NOT_REACHED();
    }
}

}

// A frame reported in a document whose top-level browsing context has left its group, as the previous one does in a
// browsing context group switch, is dropped, and its renderer is not taken for misbehaving.

TEST_CASE(a_frame_reported_in_a_document_outside_any_group_is_dropped)
{
    Test::HeadlessTestEnvironment environment { "TestChildFrameReports"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& client = view->page().client();
    auto& traversable = view->traversable();
    auto creator_origin = traversable.active_document().origin();
    traversable.active_document().browsing_context().remove();

    auto frame_id = report_child_frame(*view, document_id_of_process(*view, 0), creator_origin, {});
    VERIFY(!traversable.find(frame_id).has_value());
    VERIFY(client.is_open());

    outln("PASS: a frame reported in a document outside any browsing context group is dropped");
}

// A sandboxed frame's initial about:blank document has a new opaque origin, which its process creates before the UI
// process hears of the frame. Both processes derive that origin's nonce from the document's ID, which the process
// allocated, and a seed the UI process gave it. The UI process takes a reported document ID once, in any order, and only
// one the process could have allocated. The rest of the origin is the UI process's own: what determining the origin
// gives. A frame that is not sandboxed has its creator's origin, and a process that reports another is lying.

TEST_CASE(sandboxed_frames_get_the_nonce_derived_from_their_document_id)
{
    Test::HeadlessTestEnvironment environment { "TestChildFrameOrigins"sv };

    auto app = TRY_OR_FAIL(environment.create_application());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));
    auto create_view = [&] { return WebView::HeadlessWebView::create(theme, { 800, 600 }); };

    auto view = create_view();
    auto& traversable = view->traversable();
    auto creator_origin = traversable.active_document().origin();
    VERIFY(creator_origin.is_opaque());

    // The derived nonce is taken, even with a type and precursor that the process forged.
    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    auto document_id = document_id_of_process(*view, 10);
    auto nonce = derived_nonce(*view, document_id);
    auto frame_id = report_child_frame(*view, document_id, opaque_origin_with_nonce(nonce, URL::Origin::OpaqueData::Type::File, victim_origin.tuple()), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    auto frame = traversable.find(frame_id);
    VERIFY(frame.has_value());
    auto frame_origin = frame->active_document().origin();
    VERIFY(frame_origin.is_opaque());
    VERIFY(frame_origin.opaque_data().nonce == nonce);
    VERIFY(frame_origin.opaque_data().type == URL::Origin::OpaqueData::Type::Standard);
    VERIFY(frame_origin.opaque_data().precursor.has_value() == creator_origin.opaque_data().precursor.has_value());
    VERIFY(!frame_origin.precursor_origin().has_value() || !frame_origin.precursor_origin()->is_same_origin(victim_origin));
    auto const& frame_document_state = *frame->active_session_history_entry()->document_state;
    for (auto const& origin : { *frame_document_state.origin, *frame_document_state.initiator_origin }) {
        VERIFY(origin.opaque_data().nonce == nonce);
        VERIFY(origin.opaque_data().type == URL::Origin::OpaqueData::Type::Standard);
        VERIFY(!origin.opaque_data().precursor.has_value() || !origin.precursor_origin()->is_same_origin(victim_origin));
    }

    // A process can report its frames out of the order it created their documents in.
    auto earlier_document_id = document_id_of_process(*view, 5);
    auto earlier_frame_id = report_child_frame(*view, earlier_document_id, opaque_origin_with_nonce(derived_nonce(*view, earlier_document_id)), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    VERIFY(traversable.find(earlier_frame_id).has_value());
    VERIFY(traversable.find(earlier_frame_id)->active_document().origin().opaque_data().nonce == derived_nonce(*view, earlier_document_id));

    // A frame that is not sandboxed gets the creator's origin as the UI process holds it.
    auto inheriting_frame_id = report_child_frame(*view, document_id_of_process(*view, 20), opaque_origin_with_nonce(creator_origin.opaque_data().nonce, URL::Origin::OpaqueData::Type::File, victim_origin.tuple()), {});
    auto inheriting_frame_origin = traversable.find(inheriting_frame_id)->active_document().origin();
    VERIFY(inheriting_frame_origin.is_same_origin(creator_origin));
    VERIFY(inheriting_frame_origin.opaque_data().type == URL::Origin::OpaqueData::Type::Standard);
    VERIFY(!inheriting_frame_origin.precursor_origin().has_value());
    VERIFY(view->page().client().is_open());

    // Each process has its own seed, so the same document ID gives another process's document another nonce.
    auto other_view = create_view();
    VERIFY(*other_view->page().client().child_frame_origin_seed() != *view->page().client().child_frame_origin_seed());

    auto random_nonce_view = create_view();
    expect_rejected(*random_nonce_view, "a sandboxed frame with a nonce that is not derived"sv, [&] {
        report_child_frame(*random_nonce_view, document_id_of_process(*random_nonce_view, 0), URL::Origin::create_opaque(), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    });

    auto other_document_nonce_view = create_view();
    expect_rejected(*other_document_nonce_view, "a sandboxed frame with the nonce derived for another document"sv, [&] {
        auto id = document_id_of_process(*other_document_nonce_view, 0);
        report_child_frame(*other_document_nonce_view, id, opaque_origin_with_nonce(derived_nonce(*other_document_nonce_view, document_id_of_process(*other_document_nonce_view, 1))), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    });

    auto creator_nonce_view = create_view();
    expect_rejected(*creator_nonce_view, "a sandboxed frame with its creator's origin"sv, [&] {
        report_child_frame(*creator_nonce_view, document_id_of_process(*creator_nonce_view, 0), creator_nonce_view->traversable().active_document().origin(), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    });

    // The document ID must be one the process allocated itself.
    auto other_namespace_view = create_view();
    expect_rejected(*other_namespace_view, "a document ID in another process's namespace"sv, [&] {
        auto id = document_id_of_process(*other_view, 0);
        report_child_frame(*other_namespace_view, id, opaque_origin_with_nonce(derived_nonce(*other_namespace_view, id)), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    });

    auto ui_namespace_view = create_view();
    expect_rejected(*ui_namespace_view, "a document ID in the UI process's namespace"sv, [&] {
        Web::HTML::CrossProcessId id { .namespace_id = 1, .local_id = 1'000'000 };
        report_child_frame(*ui_namespace_view, id, opaque_origin_with_nonce(derived_nonce(*ui_namespace_view, id)), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    });

    auto below_floor_view = create_view();
    expect_rejected(*below_floor_view, "a document ID that the UI process allocated before initializing the process"sv, [&] {
        auto const& allocator = *below_floor_view->page().client().cross_process_id_allocator_at_initialization();
        Web::HTML::CrossProcessId id { .namespace_id = allocator.namespace_id, .local_id = allocator.next_local_id - 1 };
        report_child_frame(*below_floor_view, id, opaque_origin_with_nonce(derived_nonce(*below_floor_view, id)), Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    });

    // The process reports each document once.
    auto replay_view = create_view();
    auto replayed_id = document_id_of_process(*replay_view, 0);
    auto replayed_origin = opaque_origin_with_nonce(derived_nonce(*replay_view, replayed_id));
    VERIFY(replay_view->traversable().find(report_child_frame(*replay_view, replayed_id, replayed_origin, Web::HTML::SandboxingFlagSet::SandboxedOrigin)).has_value());
    expect_rejected(*replay_view, "a document ID reported before"sv, [&] {
        report_child_frame(*replay_view, replayed_id, replayed_origin, Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    });

    // A frame that is not sandboxed has its creator's origin.
    auto inheriting_view = create_view();
    expect_rejected(*inheriting_view, "a frame with an opaque origin that is not its creator's"sv, [&] {
        auto id = document_id_of_process(*inheriting_view, 0);
        report_child_frame(*inheriting_view, id, opaque_origin_with_nonce(derived_nonce(*inheriting_view, id)), {});
    });
    auto tuple_view = create_view();
    expect_rejected(*tuple_view, "a frame with a tuple origin that is not its creator's"sv, [&] {
        report_child_frame(*tuple_view, document_id_of_process(*tuple_view, 0), victim_origin, {});
    });

    outln("PASS: sandboxed frames get the nonce derived from their document ID, and other frames their creator's origin");
}
