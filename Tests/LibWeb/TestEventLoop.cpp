/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FetchTestDocument.h"
#include <AK/Math.h>
#include <AK/NumericLimits.h>
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/RenderingSchedulerCounters.h>
#include <LibWeb/HTML/EventLoop/TaskQueue.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Platform/FontPlugin.h>

TEST_CASE(nested_pause_handles_keep_the_event_loop_paused)
{
    install_font_plugin();

    auto* window = &Web::Bindings::create_a_window_for_testing();
    URL::URL url;
    auto document = Web::DOM::Document::create(window->relevant_settings_object().page(), *window, url);
    document->set_window(*window);
    window->set_associated_document(document);
    auto& event_loop = Web::HTML::main_thread_event_loop();

    {
        auto outer_pause = event_loop.pause();
        EXPECT(event_loop.execution_paused());

        {
            auto inner_pause = event_loop.pause();
            EXPECT(event_loop.execution_paused());
        }

        EXPECT(event_loop.execution_paused());
    }

    EXPECT(!event_loop.execution_paused());
}

TEST_CASE(rendering_scheduler_duration_preserves_truncation)
{
    for (auto duration : { 0.0, 0.0005, 0.0015, 1.2349, 2.5, 1000.1234 })
        EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(duration), static_cast<u64>(duration * 1000.0));
    EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(0.0005), 0u);
    EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(0.0015), 1u);
    EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(1.2349), 1234u);
}

TEST_CASE(rendering_scheduler_duration_rejects_invalid_intervals)
{
    for (auto duration : { -0.0, -0.0005, -1.0, AK::NaN<double>, AK::Infinity<double>, -AK::Infinity<double>, NumericLimits<double>::max() })
        EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(duration), 0u);
}

TEST_CASE(rendering_scheduler_duration_checks_the_unsigned_boundary)
{
    constexpr double boundary_ms = 0x1p64 / 1000.0;
    EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(boundary_ms), 0u);
    EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(nextafter(boundary_ms, AK::Infinity<double>)), 0u);
    EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(nextafter(boundary_ms, 0.0)), 0xfffffffffffff000ULL);
    EXPECT_EQ(Web::HTML::rendering_scheduler_duration_microseconds(0x1p63 / 1000.0), 0x8000000000000000ULL);
}

TEST_CASE(tasks_awaiting_replies_preserve_source_order)
{
    using namespace Web::HTML;
    Core::EventLoop event_loop;
    install_font_plugin();
    (void)Web::Bindings::create_a_window_for_testing();
    auto& loop = main_thread_event_loop();
    auto& queue = loop.task_queue();
    auto steps = GC::create_function(loop.heap(), [] { });
    auto first = queue_a_task(Task::Source::NavigationAndTraversal, loop, nullptr, steps);
    EXPECT(queue.hold_last_added_task(first));
    auto second = queue_a_task(Task::Source::NavigationAndTraversal, loop, nullptr, steps);
    EXPECT(queue.hold_last_added_task(second));
    queue.release_task(second);
    auto idle = queue_a_task(Task::Source::IdleTask, loop, nullptr, steps, Task::Priority::Idle);
    auto other = queue_a_task(Task::Source::Networking, loop, nullptr, steps);
    EXPECT(queue.has_runnable_tasks());
    EXPECT_EQ(queue.take_first_runnable()->id(), other);
    EXPECT(!queue.has_runnable_tasks());
    EXPECT(!queue.take_first_runnable());

    queue.release_task(first);
    EXPECT(queue.has_runnable_tasks());
    EXPECT_EQ(queue.take_first_runnable()->id(), first);
    EXPECT_EQ(queue.take_first_runnable()->id(), second);
    EXPECT_EQ(queue.take_first_runnable()->id(), idle);
    EXPECT(!queue.has_runnable_tasks());
}

TEST_CASE(discarding_a_held_task_releases_its_source)
{
    using namespace Web::HTML;
    Core::EventLoop event_loop;
    install_font_plugin();
    auto document = create_test_document();
    auto& loop = main_thread_event_loop();
    auto& queue = loop.task_queue();
    auto steps = GC::create_function(loop.heap(), [] { });
    struct Discards : RefCounted<Discards> {
        GC_HOLDS_NO_CELL_EDGES;
        size_t count { 0 };
    };
    auto discards = make_ref_counted<Discards>();
    auto discard = GC::create_function(loop.heap(), GC::captures(discards), [](auto& discards) { ++discards->count; });
    for (bool destroy_document : { false, true }) {
        auto first = queue_a_task(Task::Source::NavigationAndTraversal, loop, document, steps, Task::Priority::Normal, discard);
        EXPECT(queue.hold_last_added_task(first));
        auto second = queue_a_task(Task::Source::NavigationAndTraversal, loop, nullptr, steps);
        if (destroy_document)
            document->destroy();
        else
            queue.remove_tasks_matching([&](auto const& task) { return task.id() == first; });
        queue.release_task(first);
        EXPECT(queue.has_runnable_tasks());
        EXPECT_EQ(queue.take_first_runnable()->id(), second);
        EXPECT_EQ(discards->count, destroy_document ? 2u : 1u);
    }
}
