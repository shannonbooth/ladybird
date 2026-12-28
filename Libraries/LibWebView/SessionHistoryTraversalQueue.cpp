/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibWebView/CanonicalSessionHistoryEntry.h>
#include <LibWebView/SessionHistoryTraversalQueue.h>

namespace WebView {

void SessionHistoryTraversalQueue::append_session_history_traversal_steps(SessionHistoryTraversalSteps steps)
{
    m_algorithm_set.append({ {}, move(steps), ++m_last_enqueued_sequence_number, {} });
    schedule_processing();
}

void SessionHistoryTraversalQueue::append_history_commit_steps(SessionHistoryTraversalSteps steps)
{
    // Resuming an earlier operation cannot separate consecutive browser presses.
    m_algorithm_set.append({ {}, move(steps), m_last_enqueued_sequence_number, {}, false });
    schedule_processing();
}

void SessionHistoryTraversalQueue::set_position_pending(bool pending)
{
    m_position_pending = pending;
    if (!pending)
        schedule_processing();
}

void SessionHistoryTraversalQueue::append_session_history_synchronous_navigation_steps(Web::HTML::CrossProcessId target_navigable, RefPtr<CanonicalSessionHistoryEntry> target_entry, SessionHistoryTraversalSteps steps)
{
    m_algorithm_set.append({ target_navigable, move(steps), ++m_last_enqueued_sequence_number, move(target_entry), false });
    // Reflect a synchronous push before a later browser press selects a destination.
    if (m_position_pending && (!m_running_steps || m_running_steps->is_resolved()))
        process_queue();
    else
        schedule_processing();
}

void SessionHistoryTraversalQueue::for_each_synchronous_navigation_target_entry(Web::HTML::CrossProcessId target_navigable, Function<void(CanonicalSessionHistoryEntry&)> const& callback) const
{
    for (auto const& item : m_algorithm_set) {
        if (item.target_navigable == target_navigable && item.target_entry)
            callback(*item.target_entry);
    }
}

Optional<SessionHistoryTraversalQueue::Item> SessionHistoryTraversalQueue::take_first_synchronous_navigation_steps_not_targeting(HashTable<Web::HTML::CrossProcessId> const& excluded_navigables)
{
    auto index = m_algorithm_set.find_first_index_if([&](auto const& item) {
        return item.target_navigable.has_value()
            && !excluded_navigables.contains(*item.target_navigable);
    });
    if (!index.has_value())
        return {};
    return m_algorithm_set.take(*index);
}

void SessionHistoryTraversalQueue::process_queue()
{
    for (;;) {
        if (m_running_steps && !m_running_steps->is_resolved() && !m_running_steps->is_rejected()) {
            m_running_steps->when_resolved([weak_this = make_weak_ptr()](Empty) {
                if (weak_this)
                    weak_this->process_queue();
            });
            return;
        }

        if (m_algorithm_set.is_empty())
            return;

        // Selections and fences depend on the preceding position. Writes and ready documents can already commit.
        auto index = m_algorithm_set.find_first_index_if([&](auto const& item) {
            return !m_position_pending || !item.requires_settled_position;
        });
        if (!index.has_value())
            return;
        auto item = m_algorithm_set.take(*index);
        m_running_steps = Core::Promise<Empty>::construct();
        item.steps(*m_running_steps);
    }
}

void SessionHistoryTraversalQueue::schedule_processing()
{
    if (m_processing_scheduled)
        return;
    m_processing_scheduled = true;
    Core::deferred_invoke([weak_this = make_weak_ptr()] {
        if (!weak_this)
            return;
        weak_this->m_processing_scheduled = false;
        weak_this->process_queue();
    });
}

}
