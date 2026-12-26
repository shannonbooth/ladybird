/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "TestPageClient.h"
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>

namespace {

using namespace Web::HTML;

void wait_for_task(Task::Source source)
{
    struct Barrier : RefCounted<Barrier> {
        GC_HOLDS_NO_CELL_EDGES;
        bool reached { false };
    };
    auto barrier = make_ref_counted<Barrier>();
    auto& loop = main_thread_event_loop();
    queue_a_task(source, loop, nullptr, GC::create_function(loop.heap(), GC::captures(barrier), [](auto& barrier) { barrier->reached = true; }));
    loop.spin_until(GC::create_function(loop.heap(), GC::captures(barrier), [](auto& barrier) { return barrier->reached; }));
}

GC::Ref<TestPageClient> create_page()
{
    install_font_plugin();
    (void)Web::Bindings::create_a_window_for_testing();
    auto client = GC::Heap::the().allocate<TestPageClient>();
    auto page = Web::Page::create(client);
    client->m_page = page.ptr();
    auto traversable = LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
    page->set_top_level_traversable(traversable);
    return client;
}

}

TEST_CASE(javascript_url_admission_precedes_the_default_policy_and_script)
{
    Core::EventLoop event_loop;
    auto client = create_page();
    auto& navigable = *client->page().local_traversable();
    auto document = navigable.active_document();
    auto& settings = document->relevant_settings_object();
    auto run = [&](Utf16String const& script) {
        return Web::Bindings::evaluate_script_for_testing(settings, script).string;
    };
    EXPECT_EQ(run(R"JS(
        window.calls = "";
        const meta = document.createElement("meta");
        meta.httpEquiv = "Content-Security-Policy";
        meta.content = "require-trusted-types-for 'script'; script-src 'unsafe-inline'";
        document.head.append(meta);
        trustedTypes.createPolicy("default", { createScript(source) { calls += "P"; return source; } });
        location.href = "javascript:calls += 'x'; 'replacement'";
        "requested";
    )JS"_utf16),
        "requested"_utf16);
    VERIFY(client->javascript_url_replies.size() == 1);
    wait_for_task(Task::Source::Networking);
    EXPECT_EQ(run("calls"_utf16), ""_utf16);
    client->javascript_url_replies[0]->function()(false);
    wait_for_task(Task::Source::NavigationAndTraversal);
    EXPECT_EQ(run("calls"_utf16), ""_utf16);
    EXPECT(navigable.active_document() == document);
    EXPECT(navigable.ongoing_navigation().has<Empty>());

    (void)run(R"JS(
        location.href = "javascript:void (calls += 'a')";
        location.href = "javascript:void (calls += 'b')";
    )JS"_utf16);
    VERIFY(client->javascript_url_replies.size() == 3);
    client->javascript_url_replies[2]->function()(true);
    wait_for_task(Task::Source::Networking);
    EXPECT_EQ(run("calls"_utf16), ""_utf16);
    client->javascript_url_replies[1]->function()(true);
    EXPECT_EQ(run("calls"_utf16), ""_utf16);
    wait_for_task(Task::Source::NavigationAndTraversal);
    EXPECT_EQ(run("calls"_utf16), "PaPb"_utf16);
    EXPECT_EQ(client->failed_navigations.size(), 2u);
}

TEST_CASE(canceled_javascript_url_admission_cannot_revive_a_task)
{
    Core::EventLoop event_loop;
    auto client = create_page();
    auto& navigable = *client->page().local_traversable();
    auto document = navigable.active_document();
    auto& settings = document->relevant_settings_object();
    auto start = [&] {
        (void)Web::Bindings::evaluate_script_for_testing(settings, "location.href = \"javascript:void (window.ran = true)\""_utf16);
        return navigable.ongoing_navigation().get<Utf16String>();
    };
    auto stopped = start();
    navigable.stop_loading();
    wait_for_task(Task::Source::NavigationAndTraversal);
    auto canceled = start();
    navigable.cancel_queued_javascript_url_navigations();
    wait_for_task(Task::Source::NavigationAndTraversal);
    auto ended = start();
    navigable.navigation_ended(ended);
    wait_for_task(Task::Source::NavigationAndTraversal);

    auto replaced = start();
    auto& window = *document->window();
    auto replacement = Web::DOM::Document::create(document->page(), window);
    replacement->set_id(client->allocate_cross_process_id());
    replacement->set_origin(document->origin());
    replacement->set_browsing_context(document->browsing_context());
    replacement->set_window(window);
    window.set_associated_document(replacement);
    navigable.set_active_document(replacement);
    navigable.adopt_navigation_started_in_ui_process("next"_utf16);
    VERIFY(client->javascript_url_replies.size() == 4);
    for (auto& reply : client->javascript_url_replies)
        reply->function()(true);
    wait_for_task(Task::Source::NavigationAndTraversal);
    EXPECT(navigable.ongoing_navigation() == "next"_utf16);
    EXPECT(!Web::Bindings::evaluate_script_for_testing(settings, "window.ran === true"_utf16).boolean);
    VERIFY(client->failed_navigations.size() == 3);
    EXPECT_EQ(client->failed_navigations[0], stopped);
    EXPECT_EQ(client->failed_navigations[1], canceled);
    EXPECT_EQ(client->failed_navigations[2], replaced);
}

TEST_CASE(removing_an_iframe_discards_its_pending_javascript_url)
{
    Core::EventLoop event_loop;
    auto client = create_page();
    auto& settings = client->page().local_traversable()->active_document()->relevant_settings_object();
    (void)Web::Bindings::evaluate_script_for_testing(settings, R"JS(
        window.ran = false;
        const frame = document.createElement("iframe");
        document.body.append(frame);
        frame.contentWindow.location.href = "javascript:void (parent.ran = true)";
    )JS"_utf16);
    VERIFY(client->javascript_url_replies.size() == 1);
    (void)Web::Bindings::evaluate_script_for_testing(settings, "frame.remove()"_utf16);
    wait_for_task(Task::Source::NavigationAndTraversal);
    EXPECT_EQ(client->failed_navigations.size(), 1u);
    client->javascript_url_replies[0]->function()(true);
    wait_for_task(Task::Source::NavigationAndTraversal);
    EXPECT(!Web::Bindings::evaluate_script_for_testing(settings, "window.ran"_utf16).boolean);
    EXPECT_EQ(client->failed_navigations.size(), 1u);
}

TEST_CASE(javascript_url_document_preparation_preserves_the_active_window_until_activation)
{
    Core::EventLoop event_loop;
    auto client = create_page();
    auto& navigable = *client->page().local_traversable();
    auto document = navigable.active_document();
    auto window = navigable.active_window();
    auto& settings = document->relevant_settings_object();
    (void)Web::Bindings::evaluate_script_for_testing(settings, "location.href = \"javascript:'<script>window.parsed = true</script>'\""_utf16);
    VERIFY(client->javascript_url_replies.size() == 1);
    GC::Heap::the().collect_garbage();
    client->javascript_url_replies[0]->function()(true);
    wait_for_task(Task::Source::NavigationAndTraversal);
    VERIFY(client->finalization.has_value());
    auto const& request = *client->finalization;
    auto operation_id = *client->history_operation_id;
    auto& executor = client->page().history_executor();
    GC::Heap::the().collect_garbage();

    DocumentInitialization initialization {
        .document_id = *request.document_id,
        .creation_url = document->url(),
        .origin = document->origin(),
        .opener_policy = {},
        .permissions_policy = {},
        .window = ReusedWindow { client->allocate_cross_process_id() },
        .environment_id = settings.id(),
        .active_service_worker = {},
        .new_browsing_context_group_id = {},
        .referrer = {},
        .navigation_cache_mode = {},
    };
    auto prepare = [&] {
        return executor.prepare_javascript_url_document(operation_id, navigable.id(), request.navigation_id, initialization);
    };
    EXPECT(!prepare());
    initialization.window = ReusedWindow { document->id() };
    EXPECT(!executor.prepare_javascript_url_document(operation_id, navigable.id(), "stale"_utf16, initialization));
    EXPECT(prepare());
    EXPECT(!prepare());
    GC::Heap::the().collect_garbage();
    wait_for_task(Task::Source::Networking);
    EXPECT(navigable.active_document() == document);
    EXPECT(navigable.active_window() == window);
    EXPECT(&window->associated_document() == document.ptr());
    EXPECT_EQ(Web::Bindings::evaluate_script_for_testing(settings, "typeof window.parsed"_utf16).string, "undefined"_utf16);
    executor.complete_ui_history_operation(operation_id, {}, {});
    EXPECT(!prepare());
    EXPECT(navigable.active_document() == document);
}
