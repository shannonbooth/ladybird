/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FetchTestDocument.h"
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>

TEST_CASE(disposing_a_later_visit_preserves_the_selection_after_an_interrupted_forward)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    auto document = create_test_document();
    auto& navigable = *document->navigable();
    auto& page = document->page();
    auto displayed = navigable.active_session_history_entry();
    auto make_entry = [&](int step) {
        auto entry = Web::HTML::SessionHistoryEntry::create(Web::HTML::DirectiveState::create(page.client().allocate_cross_process_id()));
        entry->set_document_state(Web::HTML::DocumentState::create(page.client().allocate_cross_process_id()));
        entry->set_step(step);
        return entry;
    };
    auto selected = make_entry(1);
    auto later = make_entry(2);
    navigable.set_current_session_history_entry(selected);

    // The parent pushes after Forward selected the second entry but left the first on screen.
    page.history_executor().reconcile_displayed_history_entry(navigable.id(), session_history_entry_identity(*displayed), displayed->step_value().value(), { session_history_entry_identity(*later) });
    EXPECT_EQ(navigable.active_session_history_entry(), displayed);
    EXPECT_EQ(navigable.current_session_history_entry(), selected);
}

TEST_CASE(sandboxed_popup_takes_the_origin_its_owner_determined)
{
    install_font_plugin();
    auto opener = create_test_document();

    auto initial_history_entry = Web::HTML::create_initial_session_history_entry_descriptor({ 2, 1 }, { 2, 2 }, {}, {});
    auto origin = URL::Origin::create_opaque();
    initial_history_entry.document_state.origin = origin;

    auto& page = Web::Bindings::create_a_window_for_testing().relevant_settings_object().page();
    auto popup = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, opener->browsing_context(), move(initial_history_entry), {}, {}, Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    page.set_top_level_traversable(popup);

    EXPECT_EQ(popup->active_document()->origin(), origin);
}

TEST_CASE(document_activation_does_not_cancel_a_newer_navigation_during_beforeunload)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    auto document = create_test_document();
    auto& navigable = *document->navigable();
    auto& page = document->page();
    auto navigation_id = "next"_utf16;
    navigable.adopt_navigation_started_in_ui_process(navigation_id);

    using Result = Web::HTML::CheckIfUnloadingIsCanceledResult;
    struct UnloadCheck : RefCounted<UnloadCheck> {
        GC_HOLDS_NO_CELL_EDGES;
        Optional<Result> result;
    };
    auto check = make_ref_counted<UnloadCheck>();
    page.history_executor().run_ui_beforeunload_check(page.client().allocate_cross_process_id(), { document->id() }, navigation_id, {}, {}, Web::HTML::UnloadPromptShown::No,
        GC::create_function(document->heap(), GC::captures(check), [](auto& check, Result status, Web::HTML::UnloadPromptShown) {
            check->result = status;
        }));

    auto& window = *document->window();
    auto replacement = Web::DOM::Document::create(page, window);
    replacement->set_browsing_context(document->browsing_context());
    replacement->set_window(window);
    window.set_associated_document(replacement);
    navigable.set_active_document(replacement);

    Web::HTML::main_thread_event_loop().spin_until(GC::create_function(document->heap(), GC::captures(check), [](auto& check) { return check->result.has_value(); }));
    EXPECT_EQ(check->result.value(), Result::Continue);
}

TEST_CASE(javascript_url_for_a_previous_document_leaves_the_new_navigation_alone)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    auto document = create_test_document();
    auto& navigable = *document->navigable();

    auto& window = *document->window();
    auto replacement = Web::DOM::Document::create(document->page(), window);
    replacement->set_browsing_context(document->browsing_context());
    replacement->set_window(window);
    replacement->set_id(document->page().client().allocate_cross_process_id());
    replacement->set_origin(document->origin());
    window.set_associated_document(replacement);
    navigable.set_active_document(replacement);
    navigable.adopt_navigation_started_in_ui_process("next"_utf16);

    auto url = URL::Parser::basic_parse("javascript:void(0)"sv).release_value();
    navigable.navigate_to_a_javascript_url_from_ui_process({ document->id(), {} }, url, Web::HTML::HistoryHandlingBehavior::Replace, document->origin(), Web::HTML::create_navigation_source_snapshot_without_a_source_document(), Web::HTML::UserNavigationInvolvement::BrowserUI, Web::ContentSecurityPolicy::Directives::NavigationType::Other, "previous"_utf16);
    EXPECT(navigable.ongoing_navigation() == "next"_utf16);
}

static void check_stale_traversal_cleanup(StringView cleanup)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    auto document = create_test_document();
    auto& navigable = *document->navigable();
    static Web::HTML::CrossProcessIdAllocator navigable_ids { .namespace_id = 3 };
    navigable.set_id_for_session_history_reconstruction(navigable_ids.allocate());
    auto& executor = document->page().history_executor();
    struct ReadyJobs : RefCounted<ReadyJobs> {
        GC_HOLDS_NO_CELL_EDGES;
        unsigned count { 0 };
    };
    auto ready = make_ref_counted<ReadyJobs>();
    auto start = [&](Web::HTML::CrossProcessId operation_id, unsigned count) {
        executor.run_ui_changing_navigable_history_job(operation_id, navigable.id(),
            create_session_history_entry_descriptor(*navigable.active_session_history_entry()),
            Web::HTML::UserNavigationInvolvement::None, Web::Bindings::NavigationType::Traverse, {}, true,
            Web::HTML::HistoryStepPopulation::None,
            GC::create_function(document->heap(), GC::captures(ready), [](auto& ready, Optional<Web::HTML::ChangingNavigableHistoryStepJobDisposition>, bool, Optional<Web::HTML::NavigationSourceSnapshot>) { ++ready->count; }));
        Web::HTML::main_thread_event_loop().spin_until(GC::create_function(document->heap(), GC::captures(ready, count), [](auto& ready, auto& count) { return ready->count == count; }));
    };
    // Equal local IDs from different processes still name different operations.
    Web::HTML::CrossProcessId first { 1, 123 };
    Web::HTML::CrossProcessId second { 2, 123 };
    start(first, 1);
    start(second, 2);
    if (cleanup == "abort"sv)
        executor.abort_changing_navigable_history_job(first, navigable.id());
    else if (cleanup == "complete"sv)
        executor.complete_ui_history_operation(first, {}, {});
    else
        executor.clear_ui_changing_navigable_ongoing_traversal(first, navigable.id());
    EXPECT(navigable.ongoing_navigation() == Web::HTML::LocalNavigable::Traversal { second });
    executor.abort_changing_navigable_history_job(second, navigable.id());
    EXPECT(navigable.ongoing_navigation().has<Empty>());
    executor.complete_ui_history_operation(first, {}, {});
    executor.complete_ui_history_operation(second, {}, {});
}

TEST_CASE(aborting_an_old_traversal_preserves_the_new_renderer_marker)
{
    check_stale_traversal_cleanup("abort"sv);
}

TEST_CASE(completing_an_old_traversal_preserves_the_new_renderer_marker)
{
    check_stale_traversal_cleanup("complete"sv);
}

TEST_CASE(unloading_for_an_old_traversal_preserves_the_new_renderer_marker)
{
    check_stale_traversal_cleanup("unload"sv);
}

TEST_CASE(renderer_traversal_marker_preserves_the_full_operation_identity)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    auto document = create_test_document();
    auto& navigable = *document->navigable();
    Web::HTML::CrossProcessId first { 1, 123 };
    Web::HTML::CrossProcessId second { 2, 123 };
    navigable.set_ongoing_navigation_without_informing_navigation_api(Web::HTML::LocalNavigable::Traversal { second });
    EXPECT(navigable.ongoing_navigation() == Web::HTML::LocalNavigable::Traversal { second });
    navigable.clear_ongoing_history_traversal(first);
    EXPECT(navigable.ongoing_navigation() == Web::HTML::LocalNavigable::Traversal { second });
    navigable.clear_ongoing_history_traversal(second);
    EXPECT(navigable.ongoing_navigation().has<Empty>());
}
