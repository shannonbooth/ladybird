/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "JavaScriptURLNavigation.h"
#include "PageServer.h"
#include <AK/Random.h>
#include <LibCore/Promise.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/RendererSeed.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

using Id = Web::HTML::CrossProcessId;
using View = WebView::HeadlessWebView;

WebContentClientStub& stub_of(View& view)
{
    return static_cast<WebContentClientStub&>(view.page().client());
}

Id fresh_id(View& view)
{
    return Test::next_renderer_allocated_id(view.page().client());
}

Utf16String new_navigation_id()
{
    auto uuid = generate_random_uuid();
    return Utf16String::from_utf8_without_validation(uuid.bytes());
}

struct ChildFrameIds {
    Id frame_id;
    Id document_id;
    Id document_state_id;
    Id directive_state_id;
    Id operation_id;
};

ChildFrameIds fresh_child_frame_ids(View& view)
{
    return { fresh_id(view), fresh_id(view), fresh_id(view), fresh_id(view), fresh_id(view) };
}

bool report_child_frame(View& view, ChildFrameIds const& ids, Web::HTML::ReplicatedContainerState container = {})
{
    NonnullRefPtr client = view.page().client();
    auto& traversable = view.traversable();

    Web::HTML::PendingSessionHistoryEntryDescriptor initial_history_entry;
    initial_history_entry.url = URL::about_blank();
    initial_history_entry.document_state.id = ids.document_state_id;
    initial_history_entry.directive_state_id = ids.directive_state_id;
    stub_of(view).did_create_child_frame(view.page().id(), traversable.id(), traversable.active_document().id(), ids.frame_id, move(container), {}, move(initial_history_entry), ids.document_id, ids.operation_id);
    return client->is_open() && traversable.find(ids.frame_id).has_value();
}

bool holds_entry_with_key(WebView::CanonicalTraversable const& traversable, Utf16String const& key)
{
    auto has_key = [&](auto const& entry) { return entry->navigation_api_key == key; };
    if (has_key(traversable.active_session_history_entry()))
        return true;
    if (auto entries = traversable.session_history().get_session_history_entries(traversable); entries.has_value() && any_of(*entries, has_key))
        return true;
    return any_of(traversable.queued_same_document_session_history_entries(traversable), has_key);
}

bool replace_state(View& view, Id operation_id, Id directive_state_id)
{
    auto& traversable = view.traversable();
    auto active_entry = traversable.active_session_history_entry();
    VERIFY(active_entry);
    auto key = new_navigation_id();

    stub_of(view).request_history_operation(view.page().id(), operation_id,
        Web::FinalizeSameDocumentNavigationHistoryOperationParameters {
            .navigable_id = traversable.id(),
            .document_id = traversable.active_document().id(),
            .target_entry = {
                .url = traversable.active_document_url(),
                .document_state_id = active_entry->document_state->id,
                .classic_history_api_state = {},
                .navigation_api_state = {},
                .navigation_api_key = key,
                .navigation_api_id = new_navigation_id(),
                .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
                .scroll_position_data = {},
                .directive_state_id = directive_state_id,
                .directive_state_value = {},
            },
            .entry_to_replace = active_entry->identity(),
            .previous_entry_persisted_state = {},
            .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
        });
    return view.page().client().is_open() && holds_entry_with_key(traversable, key);
}

struct JavaScriptURLIds {
    Id operation_id;
    Id document_id;
    Id document_state_id;
    Id directive_state_id;
};

JavaScriptURLIds fresh_javascript_url_ids(View& view)
{
    return { fresh_id(view), fresh_id(view), fresh_id(view), fresh_id(view) };
}

Utf16String start_javascript_url(View& view, WebView::CanonicalNavigable& navigable)
{
    auto navigation_id = new_navigation_id();
    Test::request_javascript_url_navigation(stub_of(view), view.page().id(), navigable, navigation_id);
    return navigation_id;
}

bool finish_javascript_url(View& view, WebView::CanonicalNavigable& navigable, Utf16String const& navigation_id, JavaScriptURLIds const& ids)
{
    auto navigation = navigable.navigation_with_id(navigation_id);
    VERIFY(navigation);

    stub_of(view).request_history_operation(view.page().id(), ids.operation_id,
        Web::FinalizeCrossDocumentNavigationHistoryOperationParameters {
            .navigable_id = navigable.id(),
            .javascript_url_history_entry = Web::JavaScriptURLHistoryEntry {
                .initiator_origin = navigable.active_document().origin(),
                .entry_to_replace = navigable.active_session_history_entry()->identity(),
                .document_state_id = ids.document_state_id,
                .navigation_api_key = new_navigation_id(),
                .navigation_api_id = new_navigation_id(),
                .directive_state_id = ids.directive_state_id,
            },
            .navigation_id = navigation_id,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .document_id = ids.document_id,
        });
    if (!view.page().client().is_open() || !navigation->history_entry)
        return false;
    auto const& populated_document = navigation->history_entry->document_state->populated_document;
    return populated_document && populated_document->id() == ids.document_id;
}

bool run_javascript_url(View& view, JavaScriptURLIds const& ids)
{
    auto navigation_id = start_javascript_url(view, view.traversable());
    return finish_javascript_url(view, view.traversable(), navigation_id, ids);
}

}

TEST_CASE(child_frame_ids_are_introduced_in_order)
{
    Test::HeadlessTestEnvironment environment { "TestChildFrameIdsAreIntroducedInOrder"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto earlier = fresh_child_frame_ids(*view);
    auto later = fresh_child_frame_ids(*view);
    EXPECT(report_child_frame(*view, later));
    EXPECT(!report_child_frame(*view, earlier));
    EXPECT(!view->page().client().is_open());

    view = Test::create_view();
    auto ids = fresh_child_frame_ids(*view);
    EXPECT(report_child_frame(*view, ids));
    auto replayed = fresh_child_frame_ids(*view);
    replayed.document_id = ids.document_id;
    EXPECT(!report_child_frame(*view, replayed));
    EXPECT(!view->page().client().is_open());
}

// Script that runs between a same-document navigation's start and its report creates frames, which the process
// introduces first.
TEST_CASE(reentrant_script_introduces_ids_in_order)
{
    Test::HeadlessTestEnvironment environment { "TestReentrantScriptIntroducesIdsInOrder"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    // NB: The navigation API fires no events in a document with an opaque origin.
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<!DOCTYPE html><title>loaded</title>"sv }; } };
    auto view = Test::create_view();
    Utf16String title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    VERIFY(Test::spin_until([&] { return title == "loaded"sv; }));

    view->run_javascript(R"js(
        const append_frame = () => document.body.append(document.createElement("iframe"));
        navigation.addEventListener("currententrychange", append_frame, { once: true });
        history.pushState(null, "", "#:~:text=pushed");
        navigation.addEventListener("navigate", append_frame, { once: true });
        location.hash = ":~:text=navigated";
        document.title = "done";
    )js"_string);
    EXPECT(Test::spin_until([&] { return title == "done"sv && view->traversable().children().size() == 2; }));
    EXPECT(view->page().client().is_open());
    view->on_title_change = nullptr;
}

TEST_CASE(ids_outside_the_process_namespace_are_misbehavior)
{
    Test::HeadlessTestEnvironment environment { "TestIdsOutsideTheProcessNamespaceAreMisbehavior"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto other_process_view = Test::create_view();
    auto expect_misbehavior = [&](Id document_id) {
        auto view = Test::create_view();
        auto ids = fresh_child_frame_ids(*view);
        ids.document_id = document_id;
        EXPECT(!report_child_frame(*view, ids));
        EXPECT(!view->page().client().is_open());
    };
    expect_misbehavior(fresh_id(*other_process_view));
    expect_misbehavior(app->allocate_ui_process_cross_process_id());

    auto view = Test::create_view();
    auto ids = fresh_child_frame_ids(*view);
    ids.document_id = ids.frame_id;
    EXPECT(!report_child_frame(*view, ids));
    EXPECT(!view->page().client().is_open());

    view = Test::create_view();
    EXPECT(!replace_state(*view, app->allocate_ui_process_cross_process_id(), view->traversable().active_session_history_entry()->directive_state_id));
    EXPECT(!view->page().client().is_open());
}

TEST_CASE(javascript_url_ids_are_taken_once)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLIdsAreTakenOnce"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto ids = fresh_javascript_url_ids(*view);
    EXPECT(run_javascript_url(*view, ids));

    auto replayed = fresh_javascript_url_ids(*view);
    replayed.directive_state_id = ids.document_state_id;
    EXPECT(!run_javascript_url(*view, replayed));
    EXPECT(!view->page().client().is_open());
}

TEST_CASE(same_document_directive_states_are_held_or_new)
{
    Test::HeadlessTestEnvironment environment { "TestSameDocumentDirectiveStatesAreHeldOrNew"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    EXPECT(replace_state(*view, fresh_id(*view), view->traversable().active_session_history_entry()->directive_state_id));
    EXPECT(replace_state(*view, fresh_id(*view), fresh_id(*view)));

    auto frame_ids = fresh_child_frame_ids(*view);
    EXPECT(report_child_frame(*view, frame_ids));
    EXPECT(!replace_state(*view, fresh_id(*view), frame_ids.directive_state_id));
    EXPECT(view->page().client().is_open());
}

TEST_CASE(initial_about_blank_directive_state_is_held_after_later_ids)
{
    Test::HeadlessTestEnvironment environment { "TestInitialAboutBlankDirectiveStateIsHeldAfterLaterIds"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto& traversable = view->traversable();
    view->run_javascript(R"js(
        document.body.append(document.createElement("iframe"));
        history.pushState(null, "", "#pushed");
    )js"_string);
    EXPECT(Test::spin_until([&] { return traversable.active_session_history_entry()->url.serialize() == "about:blank#pushed"sv; }));
    EXPECT_EQ(traversable.children().size(), 1u);
    EXPECT(view->page().client().is_open());
}

TEST_CASE(child_frames_have_derived_origins_and_environments)
{
    Test::HeadlessTestEnvironment environment { "TestChildFramesHaveDerivedOriginsAndEnvironments"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto const& seed = *view->page().client().renderer_seed();
    auto& traversable = view->traversable();
    auto environment_of = [](WebView::CanonicalDocument const& document) { return document.relevant_global_object().relevant_settings_object().id(); };

    auto ids = fresh_child_frame_ids(*view);
    VERIFY(report_child_frame(*view, ids));
    auto const& document = traversable.find(ids.frame_id)->active_document();
    EXPECT(document.origin().is_same_origin(traversable.active_document().origin()));
    EXPECT(environment_of(document) == Web::HTML::derive_environment_id(seed, ids.document_id));

    auto sandboxed_ids = fresh_child_frame_ids(*view);
    Web::HTML::ReplicatedContainerState container;
    container.element.iframe_sandboxing_flag_set = Web::HTML::SandboxingFlagSet::SandboxedOrigin;
    VERIFY(report_child_frame(*view, sandboxed_ids, move(container)));
    auto const& sandboxed_document = traversable.find(sandboxed_ids.frame_id)->active_document();
    EXPECT(sandboxed_document.origin().is_opaque());
    EXPECT(sandboxed_document.origin().opaque_data().nonce == Web::HTML::derive_sandboxed_origin_nonce(seed, sandboxed_ids.document_id));
    EXPECT(environment_of(sandboxed_document) == Web::HTML::derive_environment_id(seed, sandboxed_ids.document_id));
}

TEST_CASE(javascript_url_document_gets_its_environment_from_the_host)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLDocumentEnvironment"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<!DOCTYPE html>"sv }; } };
    auto url = server.url("localhost"sv, "/document"sv);
    view->load_from_browser_ui(url);
    VERIFY(Test::spin_until([&] { return traversable.active_document_url() == url && !view->is_loading(); }));

    size_t loads_finished = 0;
    view->on_load_finish = [&](auto const&) { ++loads_finished; };
    auto ids = fresh_javascript_url_ids(*view);
    auto navigation_id = start_javascript_url(*view, traversable);
    EXPECT(view->is_loading());
    VERIFY(finish_javascript_url(*view, traversable, navigation_id, ids));
    auto navigation = traversable.navigation_with_id(navigation_id);
    auto const& initialization = navigation->state.get<WebView::CanonicalNavigation::PreparingJavaScriptURLDocument>().initialization;
    auto const& window = navigation->history_entry->document_state->populated_document->relevant_global_object();
    auto expected_id = Web::HTML::derive_environment_id(*view->page().client().renderer_seed(), ids.document_id);
    EXPECT(initialization.environment_id == expected_id);
    EXPECT(window.relevant_settings_object().id() == expected_id);
    EXPECT(initialization.creation_url == url);
    EXPECT(initialization.window.get<Web::HTML::NewWindow>().agent_cluster_id == window.agent().agent_cluster_id());
    EXPECT(&window.agent() == &traversable.active_document().relevant_global_object().agent());

    // The test page has no retained response for this report.
    VERIFY(Test::spin_until([&] { return !traversable.navigation_with_id(navigation_id); }));
    EXPECT(!view->is_loading());
    EXPECT_EQ(loads_finished, 1u);
    view->on_load_finish = nullptr;
    EXPECT(view->page().client().is_open());
    EXPECT(!traversable.ongoing_navigation_id().has_value());
}

TEST_CASE(javascript_url_in_iframe_sandboxed_from_its_origin_is_refused)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLInIframeSandboxedFromItsOriginIsRefused"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto& traversable = view->traversable();
    auto runs_javascript_url_in_iframe_with = [&](Web::HTML::SandboxingFlagSet flags) {
        auto ids = fresh_child_frame_ids(*view);
        Web::HTML::ReplicatedContainerState container;
        container.element.iframe_sandboxing_flag_set = flags;
        VERIFY(report_child_frame(*view, ids, move(container)));
        auto& frame = *traversable.find(ids.frame_id);
        auto navigation_id = start_javascript_url(*view, frame);
        if (!frame.navigation_with_id(navigation_id))
            return false;
        return finish_javascript_url(*view, frame, navigation_id, fresh_javascript_url_ids(*view));
    };

    EXPECT(runs_javascript_url_in_iframe_with({}));
    EXPECT(runs_javascript_url_in_iframe_with(Web::HTML::SandboxingFlagSet::SandboxedPointerLock));
    EXPECT(!runs_javascript_url_in_iframe_with(Web::HTML::SandboxingFlagSet::SandboxedOrigin));
    EXPECT(view->page().client().is_open());
}

TEST_CASE(javascript_url_admission_requires_the_same_target_snapshot)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLNavigationSnapshot"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    auto ids = fresh_child_frame_ids(*view);
    Web::HTML::ReplicatedContainerState container;
    container.element.iframe_sandboxing_flag_set = Web::HTML::SandboxingFlagSet::SandboxedPointerLock;
    VERIFY(report_child_frame(*view, ids, move(container)));
    auto& frame = *view->traversable().find(ids.frame_id);
    auto snapshot = frame.snapshot_javascript_url_navigation();
    auto admitted_id = start_javascript_url(*view, frame);
    auto navigation = frame.navigation_with_id(admitted_id);
    VERIFY(navigation);
    EXPECT(navigation->state.get<WebView::CanonicalNavigation::EvaluatingJavaScriptURL>().snapshot == snapshot);

    auto expect_refused = [&](auto reported) {
        auto id = new_navigation_id();
        Test::request_javascript_url_navigation(stub_of(*view), view->page().id(), frame, id, reported);
        EXPECT(!frame.navigation_with_id(id));
        EXPECT(frame.ongoing_navigation_id() == admitted_id);
        EXPECT(view->page().client().is_open());
    };
    auto reported = snapshot;
    reported.active_document_id = view->traversable().active_document().id();
    expect_refused(reported);
    reported = snapshot;
    reported.target_snapshot_params.sandboxing_flags |= Web::HTML::SandboxingFlagSet::SandboxedModals;
    expect_refused(reported);
    reported = snapshot;
    reported.target_snapshot_params.iframe_element_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::NoReferrer;
    expect_refused(reported);
    // The same creation flags can come from an inherited restriction instead of the iframe.
    reported = snapshot;
    reported.iframe_sandboxing_flags = {};
    expect_refused(reported);
}

TEST_CASE(javascript_url_navigation_does_not_replace_a_later_document)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLNavigationDoesNotReplaceALaterDocument"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    Test::PageServer server { [](StringView path) { return Test::PageResponse { .body = path == "/"sv ? "<!DOCTYPE html><iframe src='/first'></iframe>"sv : "<!DOCTYPE html>"sv }; } };
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
    auto has_loaded = [&](StringView path) {
        return traversable.children().size() == 1 && traversable.children().first()->active_document_url() == server.url("localhost"sv, path);
    };
    VERIFY(Test::spin_until([&] { return has_loaded("/first"sv); }));

    auto& frame = *traversable.children().first();
    auto navigation_id = start_javascript_url(*view, frame);
    view->run_javascript("const frame = document.querySelector('iframe'); frame.sandbox = 'allow-same-origin'; frame.src = '/second';"_string);
    VERIFY(Test::spin_until([&] { return has_loaded("/second"sv); }));

    EXPECT(!finish_javascript_url(*view, frame, navigation_id, fresh_javascript_url_ids(*view)));
    EXPECT(!frame.navigation_with_id(navigation_id));
    EXPECT(has_flag(frame.active_document().active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedNavigation));
    EXPECT(view->page().client().is_open());
}

TEST_CASE(javascript_url_document_has_the_sandbox_its_iframe_had_when_the_hub_started_the_navigation)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLDocumentHasTheSandboxItsIframeHad"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    // NB: Setting document.domain throws in any sandboxed document.
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<!DOCTYPE html><iframe></iframe><title>loaded</title>"sv }; } };
    for (auto sandbox : { "allow-scripts allow-same-origin"sv, "allow-scripts"sv }) {
        auto view = Test::create_view();
        Utf16String title;
        view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
        view->load_from_browser_ui(server.url("localhost"sv, "/"sv));
        VERIFY(Test::spin_until([&] { return title == "loaded"sv && view->traversable().children().size() == 1; }));
        auto& frame = *view->traversable().children().first();
        auto old_document_id = frame.active_document().id();
        RefPtr<Core::Promise<Empty>> gate;
        view->traversable().append_history_queue_steps([&](auto promise) { gate = move(promise); });
        VERIFY(Test::spin_until([&] { return gate != nullptr; }));

        // The page adds the sandbox before delivery, and the Hub hears of it after starting the navigation.
        view->run_javascript(MUST(String::formatted("document.querySelector('iframe').sandbox = '{}'", sandbox)));
        frame.navigate(URL::Parser::basic_parse(R"(javascript:parent.document.title = "ran"; `<script>
            let result = "not sandboxed";
            try {
                document.domain = document.domain;
            } catch {
                result = "sandboxed";
            }
            parent.document.title = result;
        </script>`)"sv)
                .release_value());

        VERIFY(Test::spin_until([&] { return title == "ran"sv && frame.navigation_being_finalized(); }));
        EXPECT(frame.snapshot_javascript_url_navigation().allows_evaluation() == (sandbox == "allow-scripts allow-same-origin"sv));
        EXPECT(frame.active_document().id() == old_document_id);
        gate->resolve({});
        VERIFY(Test::spin_until([&] { return title != "ran"sv; }));
        EXPECT_EQ(title, "not sandboxed"sv);
        EXPECT(frame.active_document().id() != old_document_id);
        EXPECT(frame.active_document().origin().is_same_origin(view->traversable().active_document().origin()));
        EXPECT(!has_flag(frame.active_document().active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedDocumentDomain));
        view->on_title_change = nullptr;
    }
}

TEST_CASE(javascript_url_document_preparation_precedes_history_replacement)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLDocumentPreparation"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    enum class Outcome {
        Prepared,
        MissingResponse,
        Abandoned,
        ClosedBeforeDispatch,
        PageClosed,
        Disconnected,
    };
    for (auto outcome : { Outcome::Prepared, Outcome::MissingResponse, Outcome::Abandoned, Outcome::ClosedBeforeDispatch, Outcome::PageClosed, Outcome::Disconnected }) {
        auto view = Test::create_view();
        auto& traversable = view->traversable();
        auto page = NonnullRefPtr { view->page() };
        auto old_entry = traversable.active_session_history_entry();
        auto old_document_id = traversable.active_document().id();

        RefPtr<Core::Promise<Empty>> gate;
        traversable.append_history_queue_steps([&](auto promise) { gate = move(promise); });
        VERIFY(Test::spin_until([&] { return gate != nullptr; }));
        if (outcome == Outcome::MissingResponse) {
            // The Hub has the result report but the page has no matching operation.
            VERIFY(run_javascript_url(*view, fresh_javascript_url_ids(*view)));
        } else {
            view->run_javascript("location.href = \"javascript:'<title>replacement</title>'\""_string);
        }
        VERIFY(Test::spin_until([&] { return traversable.navigation_being_finalized() != nullptr; }));
        auto navigation = traversable.navigation_being_finalized();
        VERIFY(navigation->state.has<WebView::CanonicalNavigation::PreparingJavaScriptURLDocument>());
        auto new_document_id = navigation->history_entry->document_state->populated_document->id();
        bool advanced = false;
        traversable.append_history_queue_steps([&](auto promise) {
            advanced = true;
            promise->resolve({});
        });

        // Resolving the gate sends the request synchronously. Its reply needs a turn of the event loop.
        VERIFY(page->history_requests().is_empty());
        if (outcome == Outcome::ClosedBeforeDispatch)
            page->close();
        gate->resolve({});
        EXPECT_EQ(page->history_requests().is_empty(), outcome == Outcome::ClosedBeforeDispatch);
        EXPECT_EQ(advanced, outcome == Outcome::ClosedBeforeDispatch);
        EXPECT(!navigation->is_finalizing());
        EXPECT(traversable.active_session_history_entry() == old_entry);
        EXPECT(traversable.active_document().id() == old_document_id);
        if (outcome == Outcome::Abandoned) {
            traversable.abandon_history_operations();
            EXPECT(advanced);
            EXPECT(!page->history_requests().is_empty());
        } else if (outcome == Outcome::PageClosed) {
            page->close();
        } else if (outcome == Outcome::Disconnected) {
            page->client().shutdown();
        }

        VERIFY(Test::spin_until([&] { return advanced && page->history_requests().is_empty(); }));
        EXPECT(!traversable.navigation_with_id(navigation->navigation_id));
        if (outcome == Outcome::Prepared) {
            EXPECT(traversable.active_session_history_entry() == navigation->history_entry);
            EXPECT(traversable.active_document().id() == new_document_id);
        } else {
            EXPECT(traversable.active_session_history_entry() == old_entry);
            EXPECT(traversable.active_document().id() == old_document_id);
            EXPECT(!view->is_loading());
        }
    }
}

TEST_CASE(a_submitted_javascript_url_document_precedes_a_newer_load)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLBeforeNewerLoad"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    auto& traversable = view->traversable();
    RefPtr<Core::Promise<Empty>> gate;
    traversable.append_history_queue_steps([&](auto promise) { gate = move(promise); });
    VERIFY(Test::spin_until([&] { return gate != nullptr; }));
    view->run_javascript("location.href = \"javascript:'<title>first</title>'\""_string);
    VERIFY(Test::spin_until([&] { return traversable.navigation_being_finalized() != nullptr; }));
    auto first = traversable.navigation_being_finalized();
    VERIFY(first->state.has<WebView::CanonicalNavigation::PreparingJavaScriptURLDocument>());
    auto first_id = first->history_entry->document_state->populated_document->id();
    RefPtr<Core::Promise<Empty>> between;
    traversable.append_history_queue_steps([&](auto promise) { between = move(promise); });

    auto newer_url = URL::Parser::basic_parse("data:text/html,<title>second</title>"sv).release_value();
    view->load_from_browser_ui(newer_url);
    VERIFY(Test::spin_until([&] {
        auto navigation = traversable.navigation_being_finalized();
        return navigation && navigation != first;
    }));
    gate->resolve({});
    VERIFY(Test::spin_until([&] { return between != nullptr; }));
    EXPECT(traversable.active_document().id() == first_id);
    between->resolve({});
    EXPECT(Test::spin_until([&] { return traversable.active_document_url() == newer_url && !view->is_loading(); }));
}

// Only a javascript: URL's document that replaces the initial about:blank document reuses its window.
TEST_CASE(javascript_url_window_environment)
{
    Test::HeadlessTestEnvironment environment { "TestJavaScriptURLWindowEnvironment"sv };
    auto app = TRY_OR_FAIL(environment.create_application());

    auto view = Test::create_view();
    auto& traversable = view->traversable();
    auto environment_of_active_document = [&] { return traversable.active_document().relevant_global_object().relevant_settings_object().id(); };
    auto run_javascript_url_and_wait = [&](StringView title) {
        auto previous_document_id = traversable.active_document().id();
        view->run_javascript(MUST(String::formatted("location.href = \"javascript:'<title>{}</title>'\"", title)));
        EXPECT(Test::spin_until([&] { return traversable.active_document().id() != previous_document_id; }));
    };

    auto initial_environment_id = environment_of_active_document();
    run_javascript_url_and_wait("reused"sv);
    EXPECT(environment_of_active_document() == initial_environment_id);

    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    view->load_from_browser_ui(URL::Parser::basic_parse("data:text/html,<title>loaded</title>"sv).release_value());
    EXPECT(Test::spin_until([&] { return loaded; }));
    view->on_load_finish = {};

    auto loaded_environment_id = environment_of_active_document();
    run_javascript_url_and_wait("new"sv);
    EXPECT(environment_of_active_document() != loaded_environment_id);
    auto const& seed = *view->page().client().renderer_seed();
    EXPECT(environment_of_active_document() == Web::HTML::derive_environment_id(seed, traversable.active_document().id()));
}
