/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/NumericLimits.h>
#include <AK/QuickSort.h>
#include <AK/StringBuilder.h>
#include <LibURL/Parser.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/SessionHistory.h>

namespace WebView {

URL::URL display_url_for_session_history_entry(Web::HTML::SessionHistoryEntryDescriptor const& entry, bool include_fragment_directive)
{
    auto displayed_url = entry.url;
    if (!include_fragment_directive || !entry.directive_state_value.has_value())
        return displayed_url;

    StringBuilder fragment;
    if (displayed_url.fragment().has_value())
        fragment.append(*displayed_url.fragment());
    fragment.append(":~:"sv);
    fragment.append(*entry.directive_state_value);
    auto fragment_string = MUST(fragment.to_string());
    displayed_url.set_fragment(fragment_string.bytes_as_string_view());
    return displayed_url;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-used-history-steps
static Vector<i32> get_all_used_history_steps(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& traversable_session_history_entries)
{
    // 1. Assert: this is running within traversable's session history traversal queue.

    // 2. Let steps be an empty ordered set of non-negative integers.
    OrderedHashTable<i32> steps;

    // 3. Let entryLists be the ordered set « traversable's session history entries ».
    Vector<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const*> entry_lists { &traversable_session_history_entries };

    // 4. For each entryList of entryLists:
    for (size_t i = 0; i < entry_lists.size(); ++i) {
        auto const* entry_list = entry_lists[i];

        // 1. For each entry of entryList:
        for (auto const& entry : *entry_list) {
            // 1. Append entry's step to steps.
            steps.set(entry->step);

            // 2. For each nestedHistory of entry's document state's nested histories, append
            //    nestedHistory's entries list to entryLists.
            for (auto const& nested_history : entry->document_state->nested_histories) {
                if (!entry_lists.contains_slow(&nested_history.entries))
                    entry_lists.append(&nested_history.entries);
            }
        }
    }

    // 5. Return steps, sorted.
    auto sorted_steps = steps.values();
    quick_sort(sorted_steps);
    return sorted_steps;
}

static bool entries_have_nested_histories(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries)
{
    for (auto const& entry : entries) {
        if (!entry->document_state->nested_histories.is_empty())
            return true;
    }
    return false;
}

static Optional<size_t> top_level_entry_index_for_step(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries, i32 step)
{
    Optional<size_t> result;
    for (size_t i = 0; i < entries.size(); ++i) {
        if (entries[i]->step > step)
            break;
        result = i;
    }
    return result;
}

static ErrorOr<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>> entries_from_descriptors(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& descriptors)
{
    CanonicalSessionHistoryEntry::DocumentStates document_states;
    Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> entries;
    entries.ensure_capacity(descriptors.size());
    for (auto const& descriptor : descriptors)
        entries.unchecked_append(TRY(CanonicalSessionHistoryEntry::create_from_descriptor(descriptor, document_states)));
    return entries;
}

static bool steps_are_valid(Vector<i32> const& steps)
{
    Optional<i32> previous_step;
    for (auto const& step : steps) {
        if (step < 0)
            return false;
        if (previous_step.has_value() && step <= *previous_step)
            return false;
        previous_step = step;
    }
    return true;
}

static bool entries_are_valid(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries)
{
    Optional<i32> previous_step;
    for (auto const& entry : entries) {
        if (entry->step < 0)
            return false;
        if (previous_step.has_value() && entry->step <= *previous_step)
            return false;
        for (auto const& nested_history : entry->document_state->nested_histories) {
            if (!entries_are_valid(nested_history.entries))
                return false;
        }
        previous_step = entry->step;
    }
    return true;
}

static bool nesting_depth_is_valid(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& entries, size_t depth = 0)
{
    if (depth > MAX_NESTED_HISTORY_DEPTH)
        return false;

    for (auto const& entry : entries) {
        for (auto const& nested_history : entry.document_state.nested_histories) {
            if (!nesting_depth_is_valid(nested_history.entries, depth + 1))
                return false;
        }
    }
    return true;
}

static CanonicalSessionHistoryEntry* entry_for_step_in_entry_list(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries, i32 step)
{
    CanonicalSessionHistoryEntry* result = nullptr;
    for (auto const& entry : entries) {
        if (entry->step > step)
            break;
        result = entry.ptr();
    }
    return result;
}

// A step found only under an inactive nested sibling (off the greatest-step<=target path) is not reachable.
static bool active_path_reaches_step(CanonicalSessionHistoryEntry const& active_entry, i32 step)
{
    if (active_entry.step == step)
        return true;
    for (auto const& nested_history : active_entry.document_state->nested_histories) {
        auto const* active_nested_entry = entry_for_step_in_entry_list(nested_history.entries, step);
        if (active_nested_entry && active_path_reaches_step(*active_nested_entry, step))
            return true;
    }
    return false;
}

ErrorOr<void> validate_snapshot_is_restorable(Vector<Web::HTML::SessionHistoryEntryDescriptor> const& descriptors, Vector<i32> const& used_steps, size_t current_used_step_index)
{
    if (descriptors.is_empty() || used_steps.is_empty() || current_used_step_index >= used_steps.size() || !nesting_depth_is_valid(descriptors))
        return Error::from_string_literal("Session history snapshot is structurally invalid");

    auto entries_or_error = entries_from_descriptors(descriptors);
    if (entries_or_error.is_error())
        return Error::from_string_literal("Session history snapshot is structurally invalid");
    auto entries = entries_or_error.release_value();
    if (!entries_are_valid(entries) || !steps_are_valid(used_steps) || get_all_used_history_steps(entries) != used_steps)
        return Error::from_string_literal("Session history snapshot is structurally invalid");

    for (auto step : used_steps) {
        auto top_level_entry_index = top_level_entry_index_for_step(entries, step);
        if (!top_level_entry_index.has_value() || !active_path_reaches_step(*entries[*top_level_entry_index], step))
            return Error::from_string_literal("Session history snapshot has a used step that is not reachable");
    }

    auto current_top_level_entry_index = top_level_entry_index_for_step(entries, used_steps[current_used_step_index]);
    if (!entries[*current_top_level_entry_index]->document_state->ever_populated)
        return Error::from_string_literal("Session history snapshot's current entry has no document state");

    return {};
}

static void clear_forward_session_history_entries(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>& entries, i32 step)
{
    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#clear-the-forward-session-history

    // 1. Assert: this is running within navigable's session history traversal queue.

    // 2. Let step be the navigable's current session history step.

    // 3. Let entryLists be the ordered set « navigable's session history entries ».
    Vector<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>*> entry_lists { &entries };

    // 4. For each entryList of entryLists:
    while (!entry_lists.is_empty()) {
        auto* entry_list = entry_lists.take_first();

        // 1. Remove every session history entry from entryList that has a step greater than step.
        entry_list->remove_all_matching([step](auto const& entry) {
            return entry->step > step;
        });

        // 2. For each entry of entryList:
        for (auto& entry : *entry_list) {
            // 1. For each nestedHistory of entry's document state's nested histories, append
            //    nestedHistory's entries list to entryLists.
            for (auto& nested_history : entry->document_state->nested_histories) {
                if (!entry_lists.contains_slow(&nested_history.entries))
                    entry_lists.append(&nested_history.entries);
            }
        }
    }
}

// AD-HOC: The back counterpart of clearing the forward session history, which removes every step before step.
// See: https://github.com/whatwg/html/issues/8620#issuecomment-1352745250
static void clear_back_session_history_entries(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>& entries, i32 step)
{
    // 1. Let entryLists be the ordered set « traversable's session history entries ».
    Vector<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>*> entry_lists { &entries };

    // 2. For each entryList of entryLists:
    while (!entry_lists.is_empty()) {
        auto* entry_list = entry_lists.take_first();

        // 1. Let shownEntry be the last session history entry of entryList that has a step less than or equal to
        //    step, if any.
        RefPtr<CanonicalSessionHistoryEntry> shown_entry;
        for (auto& entry : *entry_list) {
            if (entry->step <= step)
                shown_entry = entry;
        }

        // 2. Remove every session history entry other than shownEntry from entryList that has a step less than step.
        entry_list->remove_all_matching([&](auto const& entry) {
            return entry != shown_entry && entry->step < step;
        });

        // 3. If shownEntry is non-null, then set shownEntry's step to step.
        if (shown_entry)
            shown_entry->step = step;

        // 4. For each entry of entryList:
        for (auto& entry : *entry_list) {
            // 1. For each nestedHistory of entry's document state's nested histories, append
            //    nestedHistory's entries list to entryLists.
            for (auto& nested_history : entry->document_state->nested_histories) {
                if (!entry_lists.contains_slow(&nested_history.entries))
                    entry_lists.append(&nested_history.entries);
            }
        }
    }
}

bool TraversableSessionHistory::initialize_for_testing(Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index)
{
    if (entries.is_empty() || current_used_step_index >= used_steps.size())
        return false;
    auto canonical_entries = entries_from_descriptors(entries);
    if (canonical_entries.is_error() || get_all_used_history_steps(canonical_entries.value()) != used_steps)
        return false;

    m_entries = canonical_entries.release_value();
    m_current_session_history_step = used_steps[current_used_step_index];
    return true;
}

TraversableSessionHistory::TraversableSessionHistory(NonnullRefPtr<CanonicalSessionHistoryEntry> initial_history_entry)
{
    m_entries.append(move(initial_history_entry));
}

static void assign_fresh_ids_to_restored_entries(Vector<Web::HTML::SessionHistoryEntryDescriptor>& entries, Function<Web::HTML::CrossProcessId()> const& allocate_cross_process_id, HashMap<Web::HTML::CrossProcessId, Web::HTML::CrossProcessId>& assigned_ids)
{
    for (auto& entry : entries) {
        entry.document_state.id = assigned_ids.ensure(entry.document_state.id, [&] { return allocate_cross_process_id(); });
        for (auto& nested_history : entry.document_state.nested_histories) {
            nested_history.id = assigned_ids.ensure(nested_history.id, [&] { return allocate_cross_process_id(); });
            assign_fresh_ids_to_restored_entries(nested_history.entries, allocate_cross_process_id, assigned_ids);
        }
    }
}

static void for_each_document_state(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries, Function<void(CanonicalDocumentState&)> const& callback)
{
    for (auto const& entry : entries) {
        callback(*entry->document_state);
        for (auto const& nested_history : entry->document_state->nested_histories)
            for_each_document_state(nested_history.entries, callback);
    }
}

ErrorOr<void> TraversableSessionHistory::restore_from_ui_snapshot(Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index, Function<Web::HTML::CrossProcessId()> allocate_cross_process_id, Vector<Web::HTML::CrossProcessId> const& document_states_holding_local_file_content, Vector<Web::HTML::CrossProcessId> const& document_states_with_browser_html)
{
    TRY(validate_snapshot_is_restorable(entries, used_steps, current_used_step_index));

    HashMap<Web::HTML::CrossProcessId, Web::HTML::CrossProcessId> assigned_ids;
    assign_fresh_ids_to_restored_entries(entries, allocate_cross_process_id, assigned_ids);
    m_entries = TRY(entries_from_descriptors(entries));
    m_current_session_history_step = used_steps[current_used_step_index];

    auto set_flag_on_restored_document_states = [&](Vector<Web::HTML::CrossProcessId> const& ids, bool CanonicalDocumentState::* flag) {
        HashTable<Web::HTML::CrossProcessId> restored_ids;
        for (auto id : ids) {
            if (auto restored_id = assigned_ids.get(id); restored_id.has_value())
                restored_ids.set(*restored_id);
        }
        if (restored_ids.is_empty())
            return;
        for_each_document_state(m_entries, [&](CanonicalDocumentState& document_state) {
            if (restored_ids.contains(document_state.id))
                document_state.*flag = true;
        });
    };
    set_flag_on_restored_document_states(document_states_holding_local_file_content, &CanonicalDocumentState::held_local_file_content);
    set_flag_on_restored_document_states(document_states_with_browser_html, &CanonicalDocumentState::is_browser_html);
    return {};
}

bool TraversableSessionHistory::remove_nested_history(CanonicalNavigable const& parent_navigable, Web::HTML::CrossProcessId parent_document_state_id, Web::HTML::CrossProcessId child_navigable_id)
{
    // https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
    // Let parentDocState be container's node navigable's active session history entry's document state. The live
    // parent entry was read before these traversal steps were appended, so use the reported stable document-state
    // identity instead of resolving the UI's current step again when the IPC request arrives.
    auto parent_entry = parent_navigable.active_session_history_entry();
    if (!parent_entry || parent_entry->document_state->id != parent_document_state_id) {
        auto parent_entries = get_session_history_entries(parent_navigable);
        if (!parent_entries.has_value())
            return false;
        auto entry = parent_entries->find_if([&](auto const& entry) { return entry->document_state->id == parent_document_state_id; });
        if (entry == parent_entries->end())
            return false;
        parent_entry = *entry;
    }

    // Remove the nested history from parentDocState's nested histories whose id equals navigable's id.
    parent_entry->document_state->nested_histories.remove_all_matching([child_navigable_id](auto const& nested_history) {
        return nested_history.id == child_navigable_id;
    });

    return true;
}

void TraversableSessionHistory::clear_the_forward_session_history()
{
    clear_forward_session_history_entries(m_entries, m_current_session_history_step);
}

struct DisplacedHistoryEntry {
    Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>& entries;
    NonnullRefPtr<CanonicalSessionHistoryEntry> entry;
};

static void prune_histories_carried_by_displayed_document(TraversableSessionHistory& history, CanonicalNavigable& root, CanonicalNavigable& writer, bool writer_keeps_document)
{
    auto step = history.current_step();
    root.for_each_in_subtree([&](CanonicalNavigable& frame) {
        if (&frame == &writer || frame.is_ancestor_of(writer) || (!writer_keeps_document && writer.is_ancestor_of(frame)))
            return IterationDecision::Continue;
        if (frame.ongoing_navigation().has<OngoingTraversal>() && !frame.has_outstanding_history_load())
            return IterationDecision::Continue;
        auto const& active = frame.active_session_history_entry();
        auto raw_entries = history.get_session_history_entries(frame);
        if (!active || !raw_entries.has_value())
            return IterationDecision::Continue;
        auto& entries = const_cast<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>&>(*raw_entries);
        Vector<Web::HTML::SessionHistoryEntryIdentity> removed;
        entries.remove_all_matching([&](auto const& entry) {
            if (entry->step <= step || entry == active)
                return false;
            removed.append(entry->identity());
            return true;
        });
        if (active->step > step)
            active->step = step + 1;
        if (auto page = writer.top_level_traversable().page_hosting(frame); page && page->is_open())
            page->async_reconcile_displayed_history_entry(frame.id(), active->identity(), active->step, move(removed), false);
        return IterationDecision::Continue;
    });
}

// AD-HOC: A descendant's push must attach its displayed ancestors to the new joint step.
static Vector<DisplacedHistoryEntry> reconcile_displayed_history(TraversableSessionHistory& history, CanonicalNavigable& writer, bool writer_keeps_document)
{
    Vector<DisplacedHistoryEntry> displaced;
    auto step = history.current_step();
    for (auto* frame = writer.parent(); frame && frame->parent(); frame = frame->parent()) {
        auto const& active = frame->active_session_history_entry();
        if (!active || (active->step <= step && history.get_the_target_history_entry(*frame, step) == active.ptr()))
            continue;
        if (frame->ongoing_navigation().has<OngoingTraversal>() && !frame->has_outstanding_history_load())
            continue;
        auto raw_entries = history.get_session_history_entries(*frame);
        if (!raw_entries.has_value())
            continue;
        auto& entries = const_cast<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>&>(*raw_entries);
        Vector<Web::HTML::SessionHistoryEntryIdentity> removed;
        auto last_step = min(step, active->step);
        entries.remove_all_matching([&](auto const& entry) {
            if (entry->step <= last_step)
                return false;
            if (entry != active)
                removed.append(entry->identity());
            return true;
        });
        auto displayed_step = active->step;
        if (active->step > step) {
            prune_histories_carried_by_displayed_document(history, *frame, writer, writer_keeps_document);
            displaced.append({ entries, *active });
            displayed_step = step + 1;
        } else if (!any_of(entries, [&](auto const& entry) { return entry == active; })) {
            entries.append(*active);
        }
        if (!frame->has_outstanding_history_load())
            frame->set_current_session_history_entry(active);
        if (auto page = writer.top_level_traversable().page_hosting(*frame); page && page->is_open())
            page->async_reconcile_displayed_history_entry(frame->id(), active->identity(), displayed_step, move(removed), !frame->has_outstanding_history_load());
    }
    return displaced;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation, step 9
// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-same-document-navigation, step 5
i32 TraversableSessionHistory::push_session_history_entry(CanonicalNavigable& navigable, NonnullRefPtr<CanonicalSessionHistoryEntry> entry)
{
    VERIFY(m_current_session_history_step < NumericLimits<i32>::max());
    auto const& displayed = navigable.active_session_history_entry();
    auto writer_keeps_document = displayed && displayed->document_state == entry->document_state;
    auto writer_is_off_step = navigable.parent() && displayed && (displayed->step > current_step() || get_the_target_history_entry(navigable, current_step()) != displayed.ptr());
    auto writer_cutoff = writer_is_off_step ? min(current_step(), displayed->step) : current_step();
    auto displaced = reconcile_displayed_history(*this, navigable, writer_keeps_document);
    if (writer_keeps_document && writer_is_off_step)
        prune_histories_carried_by_displayed_document(*this, navigable, navigable, true);

    struct EntryListBeforePruning {
        CanonicalNavigable& navigable;
        Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries;
        Vector<Web::HTML::SessionHistoryEntryIdentity> identities;
        i32 displayed_step;
    };
    Vector<EntryListBeforePruning> lists_before_pruning;
    auto& traversable = navigable.top_level_traversable();
    traversable.for_each_in_inclusive_subtree([&](CanonicalNavigable& frame) {
        auto const& active = frame.active_session_history_entry();
        auto entries = get_session_history_entries(frame);
        if (!active || !entries.has_value())
            return IterationDecision::Continue;
        Vector<Web::HTML::SessionHistoryEntryIdentity> identities;
        for (auto const& entry : *entries)
            identities.append(entry->identity());
        lists_before_pruning.append({ frame, *entries, move(identities), active->step });
        return IterationDecision::Continue;
    });

    // AD-HOC: The writer's displayed parent can be outside the reachable history tree.
    if (auto entries = get_session_history_entries(navigable); entries.has_value())
        clear_forward_session_history_entries(const_cast<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>&>(*entries), writer_cutoff);

    // 1. Clear the forward session history of traversable.
    clear_the_forward_session_history();

    // 2. Set targetStep to traversable's current session history step + 1.
    auto target_step = m_current_session_history_step + 1;

    // AD-HOC: Retain the displayed entries alongside the push without overwriting the preceding visit.
    for (auto& [entries, displayed] : displaced) {
        displayed->step = target_step;
        entries.append(move(displayed));
    }

    // 3. Set historyEntry's step to targetStep.
    entry->step = target_step;

    // 4. Append historyEntry to targetEntries.
    auto target_entries = get_session_history_entries(navigable);
    VERIFY(target_entries.has_value());
    // NB: targetEntries is a list of this session history.
    const_cast<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>&>(*target_entries).append(entry);

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-history-interface:implementation-defined
    // Cap the session history to 50 steps. See: https://github.com/whatwg/html/issues/8620
    if (auto steps = used_steps(); steps.size() > maximum_step_count) {
        auto cutoff = steps[steps.size() - maximum_step_count];
        clear_back_session_history_entries(m_entries, cutoff);
    }

    // Detached displayed lists are not necessarily visited by reachable-history pruning.
    for (auto const& before : lists_before_pruning) {
        auto& frame = before.navigable;
        auto const& active = frame.active_session_history_entry();
        Vector<Web::HTML::SessionHistoryEntryIdentity> removed;
        for (auto const& identity : before.identities) {
            if (identity == active->identity() && (&frame != &navigable || !writer_keeps_document))
                continue;
            if (!any_of(before.entries, [&](auto const& entry) { return entry->identity() == identity; }))
                removed.append(identity);
        }
        if (removed.is_empty() && active->step == before.displayed_step)
            continue;
        auto select_displayed = frame.current_session_history_entry() && removed.contains_slow(frame.current_session_history_entry()->identity());
        if (auto page = traversable.page_hosting(frame); page && page->is_open())
            page->async_reconcile_displayed_history_entry(frame.id(), active->identity(), active->step, move(removed), select_displayed);
    }

    ASSERT(get_the_target_history_entry(navigable, target_step) == entry.ptr());
    return target_step;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation, step 10
// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-same-document-navigation, step 5
bool TraversableSessionHistory::replace_session_history_entry(CanonicalNavigable const& navigable, CanonicalSessionHistoryEntry const& entry_to_replace, NonnullRefPtr<CanonicalSessionHistoryEntry> entry)
{
    auto target_entries = get_session_history_entries(navigable);
    if (!target_entries.has_value())
        return false;
    // NB: targetEntries is a list of this session history.
    auto& entries = const_cast<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>&>(*target_entries);
    auto existing_entry = entries.find_if([&](auto const& entry) { return entry.ptr() == &entry_to_replace; });
    if (existing_entry == entries.end()) {
        // AD-HOC: A pruned displayed entry can be replaced without restoring its history visit.
        if (navigable.active_session_history_entry().ptr() != &entry_to_replace || !entry_to_replace.document_state->document)
            return false;
        entry->step = entry_to_replace.step;
        return true;
    }

    // 1. Replace entryToReplace with historyEntry in targetEntries.
    // 2. Set historyEntry's step to entryToReplace's step.
    entry->step = entry_to_replace.step;
    *existing_entry = move(entry);

    return true;
}

void TraversableSessionHistory::replace_displayed_entry_after_traversal(CanonicalNavigable& frame, CanonicalSessionHistoryEntry& target)
{
    auto const& displayed = *frame.active_session_history_entry();
    VERIFY(replace_session_history_entry(frame, displayed, target));

    // Earlier same-document entries can still reach the old subtree up to the replaced step.
    for (auto& child : displayed.document_state->nested_histories)
        clear_forward_session_history_entries(child.entries, displayed.step - 1);
}

void TraversableSessionHistory::update_directive_state_value(Web::HTML::CrossProcessId directive_state_id, Optional<String> directive_state_value)
{
    if (directive_state_id.namespace_id == 0 || directive_state_id.local_id == 0)
        return;

    Vector<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>>*> entry_lists { &m_entries };

    for (size_t i = 0; i < entry_lists.size(); ++i) {
        auto* entries = entry_lists[i];
        for (auto& entry : *entries) {
            if (entry->directive_state_id == directive_state_id)
                entry->directive_state_value = directive_state_value;

            for (auto& nested_history : entry->document_state->nested_histories) {
                if (!entry_lists.contains_slow(&nested_history.entries))
                    entry_lists.append(&nested_history.entries);
            }
        }
    }
}

size_t TraversableSessionHistory::current_top_level_entry_index() const
{
    return top_level_entry_index_for_step(m_entries, m_current_session_history_step).value();
}

// The index of the greatest used step that is less than or equal to step.
// AD-HOC: Use the least step if clearing the back session history removed every step up to step.
//         See: https://github.com/whatwg/html/issues/8620
static size_t index_of_used_step(Vector<i32> const& steps, i32 step)
{
    size_t index = 0;
    while (index + 1 < steps.size() && steps[index + 1] <= step)
        ++index;
    return index;
}

Web::HTML::HistoryObjectLengthAndIndex TraversableSessionHistory::projected_history_length_and_index(i32 step) const
{
    // The displaced document still owns its children until the new host acknowledges activation.
    auto steps = used_steps();
    steps.remove_all_matching([&](i32 candidate) {
        auto* entry = top_level_entry_for_step(candidate);
        return !entry || !active_path_reaches_step(*entry, candidate);
    });
    return { steps.size(), index_of_used_step(steps, step) };
}

static Optional<i32> used_step_at_index(Vector<i32> const& steps, i64 index)
{
    if (index < 0 || static_cast<size_t>(index) >= steps.size())
        return {};
    return steps[static_cast<size_t>(index)];
}

size_t TraversableSessionHistory::current_used_step_index() const
{
    return index_of_used_step(used_steps(), current_step());
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#traverse-the-history-by-a-delta
// NB: These are the first four session history traversal steps that step 4 appends. The caller runs the fifth.
Optional<i32> TraversableSessionHistory::step_at_delta(int delta) const
{
    // 1. Let allSteps be the result of getting all used history steps for traversable.
    auto all_steps = used_steps();

    // 2. Let currentStepIndex be the index of traversable's current session history step within allSteps.
    // AD-HOC: Removing a nested history can leave the current step out of allSteps until the update for the navigable's
    //         destruction runs. Count from the used step that the current step resolves to.
    auto current_step_index = index_of_used_step(all_steps, current_step());

    // 3. Let targetStepIndex be currentStepIndex plus delta.
    auto target_step_index = static_cast<i64>(current_step_index) + delta;

    // 4. If allSteps[targetStepIndex] does not exist, then abort these steps.
    return used_step_at_index(all_steps, target_step_index);
}

Optional<i32> TraversableSessionHistory::step_at_delta_from(i32 used_step, int delta) const
{
    auto all_steps = used_steps();
    auto used_step_index = all_steps.find_first_index(used_step);
    if (!used_step_index.has_value())
        return {};
    return used_step_at_index(all_steps, static_cast<i64>(*used_step_index) + delta);
}

static Vector<Web::HTML::CrossProcessId> document_states_with_flag(Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const& entries, bool CanonicalDocumentState::* flag)
{
    Vector<Web::HTML::CrossProcessId> ids;
    HashTable<Web::HTML::CrossProcessId> seen_ids;
    for_each_document_state(entries, [&](CanonicalDocumentState& document_state) {
        if (document_state.*flag && seen_ids.set(document_state.id) == HashSetResult::InsertedNewEntry)
            ids.append(document_state.id);
    });
    return ids;
}

Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::document_states_holding_local_file_content() const
{
    return document_states_with_flag(m_entries, &CanonicalDocumentState::held_local_file_content);
}

Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::document_states_with_browser_html() const
{
    return document_states_with_flag(m_entries, &CanonicalDocumentState::is_browser_html);
}

Vector<Web::HTML::SessionHistoryEntryDescriptor> TraversableSessionHistory::entries() const
{
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries;
    entries.ensure_capacity(m_entries.size());
    for (auto const& entry : m_entries)
        entries.unchecked_append(entry->descriptor());
    return entries;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-used-history-steps
Vector<i32> TraversableSessionHistory::used_steps() const
{
    return get_all_used_history_steps(m_entries);
}

CanonicalSessionHistoryEntry* TraversableSessionHistory::entry_at_step(i32 step) const
{
    Vector<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const*> lists { &m_entries };
    for (size_t i = 0; i < lists.size(); ++i) {
        for (auto const& entry : *lists[i]) {
            if (entry->step == step)
                return entry.ptr();
            for (auto const& history : entry->document_state->nested_histories) {
                if (!lists.contains_slow(&history.entries))
                    lists.append(&history.entries);
            }
        }
    }
    return nullptr;
}

bool TraversableSessionHistory::has_only_top_level_used_steps() const
{
    if (entries_have_nested_histories(m_entries))
        return false;

    auto used_steps = this->used_steps();
    if (m_entries.size() != used_steps.size())
        return false;

    for (size_t i = 0; i < m_entries.size(); ++i) {
        if (m_entries[i]->step != used_steps[i])
            return false;
    }
    return true;
}

Optional<TraversableSessionHistory::TraversalTarget> TraversableSessionHistory::traversal_target_for_step(i32 step) const
{
    auto target_step_index = used_steps().find_first_index(step);
    if (!target_step_index.has_value())
        return {};

    auto const* target_top_level_entry = top_level_entry_for_step(step);
    VERIFY(target_top_level_entry);

    return TraversalTarget {
        .target_step_index = *target_step_index,
        .changes_top_level_entry = target_top_level_entry != &current_entry(),
    };
}

Optional<Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> const&> TraversableSessionHistory::get_session_history_entries(CanonicalNavigable const& navigable) const
{
    if (navigable.is_top_level_traversable())
        return m_entries;
    // AD-HOC: Live children belong to the displayed parent even after its entry is pruned from joint history.
    auto const& parent_entry = navigable.parent()->active_session_history_entry();
    if (!parent_entry)
        return {};
    for (auto const& history : parent_entry->document_state->nested_histories) {
        if (history.id == navigable.id())
            return history.entries;
    }
    return {};
}

CanonicalSessionHistoryEntry& TraversableSessionHistory::current_entry() const
{
    return *m_entries[current_top_level_entry_index()];
}

CanonicalSessionHistoryEntry* TraversableSessionHistory::entry_at(size_t index) const
{
    if (index >= m_entries.size())
        return nullptr;
    return m_entries[index].ptr();
}

CanonicalSessionHistoryEntry* TraversableSessionHistory::top_level_entry_for_step(i32 step) const
{
    auto index = top_level_entry_index_for_step(m_entries, step);
    if (!index.has_value())
        return nullptr;
    return m_entries[*index].ptr();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-the-used-step
i32 TraversableSessionHistory::get_the_used_step(i32 step) const
{
    // 1. Let steps be the result of getting all used history steps within traversable.
    auto steps = used_steps();

    // 2. Return the greatest item in steps that is less than or equal to step.
    return steps[index_of_used_step(steps, step)];
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-the-target-history-entry
CanonicalSessionHistoryEntry* TraversableSessionHistory::get_the_target_history_entry(CanonicalNavigable const& navigable, i32 step) const
{
    // 1. Let entries be the result of getting session history entries for navigable.
    auto entries = get_session_history_entries(navigable);
    if (!entries.has_value())
        return nullptr;

    // 2. Return the item in entries that has the greatest step less than or equal to step.
    CanonicalSessionHistoryEntry* target_entry = nullptr;
    for (auto const& entry : *entries) {
        if (entry->step <= step && (!target_entry || entry->step > target_entry->step))
            target_entry = entry.ptr();
    }
    // AD-HOC: Pruning a displayed child's first visit can leave only an entry after the requested step.
    if (!target_entry && !entries->is_empty())
        return entries->first().ptr();
    return target_entry;
}

CanonicalSessionHistoryEntry* TraversableSessionHistory::history_step_target(CanonicalNavigable const& navigable, i32 step, Optional<HistoryStepTarget> const& target) const
{
    // AD-HOC: A non-traversal has no target in unrelated frames, whose displayed children remain accessible.
    if (target.has_value()) {
        if (target->navigable_id == navigable.id()) {
            if (!target->entry)
                return nullptr;
            // A replacement keeps the claimed entry's document state and Navigation API key.
            auto matches_target = [&](CanonicalSessionHistoryEntry const& entry) {
                return entry.document_state == target->entry->document_state && entry.navigation_api_key == target->entry->navigation_api_key;
            };
            if (auto entries = get_session_history_entries(navigable); entries.has_value()) {
                for (auto const& entry : *entries) {
                    if (matches_target(entry))
                        return entry.ptr();
                }
            }
            if (auto const& active = navigable.active_session_history_entry(); active && matches_target(*active))
                return active.ptr();
            return target->entry.ptr();
        }
        return nullptr;
    }
    return get_the_target_history_entry(navigable, step);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-the-history-object-length-and-index
Web::HTML::HistoryObjectLengthAndIndex TraversableSessionHistory::get_the_history_object_length_and_index(i32 step) const
{
    // 1. Let steps be the result of getting all used history steps within traversable.
    auto steps = used_steps();

    // 2. Let scriptHistoryLength be the size of steps.
    auto script_history_length = steps.size();

    // 3. Assert: steps contains step.
    auto script_history_index = steps.find_first_index(step);
    VERIFY(script_history_index.has_value());

    // 4. Let scriptHistoryIndex be the index of step in steps.
    // 5. Return (scriptHistoryLength, scriptHistoryIndex).
    return Web::HTML::HistoryObjectLengthAndIndex {
        .script_history_length = script_history_length,
        .script_history_index = *script_history_index,
    };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-session-history-entries-for-the-navigation-api
Optional<Vector<Web::HTML::SessionHistoryEntryDescriptor>> TraversableSessionHistory::get_session_history_entries_for_the_navigation_api(CanonicalNavigable const& navigable, CanonicalSessionHistoryEntry const& target_entry) const
{
    // 1. Let rawEntries be the result of getting session history entries for navigable.
    auto raw_entries = get_session_history_entries(navigable);
    if (!raw_entries.has_value())
        return {};

    // AD-HOC: A pruned displayed entry remains usable by its document without becoming a reachable visit.
    Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> retained_entries;
    if (!any_of(*raw_entries, [&](auto const& entry) { return entry.ptr() == &target_entry; })) {
        retained_entries = *raw_entries;
        size_t index = 0;
        while (index < retained_entries.size() && retained_entries[index]->step < target_entry.step)
            ++index;
        retained_entries.insert(index, const_cast<CanonicalSessionHistoryEntry&>(target_entry));
        raw_entries = retained_entries;
    }

    // 2. Let entriesForNavigationAPI be a new empty list.
    Vector<Web::HTML::SessionHistoryEntryDescriptor> entries_for_navigation_api;

    // 3. Let startingIndex be the index of the session history entry in rawEntries who has the greatest step less
    //    than or equal to targetStep.
    // AD-HOC: Use the selected target, including an earliest surviving or retained displayed entry.
    auto starting_index = raw_entries->find_first_index_if([&](auto const& entry) { return entry.ptr() == &target_entry; });
    VERIFY(starting_index.has_value());

    // 4. Append rawEntries[startingIndex] to entriesForNavigationAPI.
    entries_for_navigation_api.append(raw_entries->at(*starting_index)->descriptor());

    // 5. Let startingOrigin be rawEntries[startingIndex]'s document state's origin.
    auto const& starting_entry = *raw_entries->at(*starting_index);
    auto const& starting_origin = starting_entry.document_state->origin;

    // 6. Let i be startingIndex − 1.
    auto i = static_cast<i64>(*starting_index) - 1;

    // 7. While i > 0:
    // AD-HOC: Implement "while i >= 0" to avoid dropping a same-origin rawEntries[0].
    //         https://github.com/whatwg/html/issues/12644
    while (i >= 0) {
        auto const& entry = *raw_entries->at(static_cast<size_t>(i));

        // 1. If rawEntries[i]'s document state's origin is not same origin with startingOrigin, then break.
        auto const& entry_origin = entry.document_state->origin;
        if (entry.document_state != starting_entry.document_state
            && (!starting_origin.has_value() || !entry_origin.has_value()
                || !entry_origin->is_same_origin(*starting_origin))) {
            break;
        }

        // 2. Prepend rawEntries[i] to entriesForNavigationAPI.
        entries_for_navigation_api.prepend(entry.descriptor());

        // 3. Set i to i − 1.
        --i;
    }

    // 8. Set i to startingIndex + 1.
    i = static_cast<i64>(*starting_index) + 1;

    // 9. While i < rawEntries's size:
    while (i < static_cast<i64>(raw_entries->size())) {
        auto const& entry = *raw_entries->at(static_cast<size_t>(i));

        // 1. If rawEntries[i]'s document state's origin is not same origin with startingOrigin, then break.
        auto const& entry_origin = entry.document_state->origin;
        if (entry.document_state != starting_entry.document_state
            && (!starting_origin.has_value() || !entry_origin.has_value()
                || !entry_origin->is_same_origin(*starting_origin))) {
            break;
        }

        // 2. Append rawEntries[i] to entriesForNavigationAPI.
        entries_for_navigation_api.append(entry.descriptor());

        // 3. Set i to i + 1.
        ++i;
    }

    // 10. Return entriesForNavigationAPI.
    return entries_for_navigation_api;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#get-all-navigables-whose-current-session-history-entry-will-change-or-reload
Vector<CanonicalNavigable&> TraversableSessionHistory::get_all_navigables_whose_current_session_history_entry_will_change_or_reload(CanonicalNavigable& traversable, i32 target_step, Optional<HistoryStepTarget> const& target) const
{
    // 1. Let results be an empty list.
    Vector<CanonicalNavigable&> results;

    // 2. Let navigablesToCheck be « traversable ».
    Vector<CanonicalNavigable*> navigables_to_check { &traversable };

    // 3. For each navigable of navigablesToCheck:
    while (!navigables_to_check.is_empty()) {
        auto* navigable = navigables_to_check.take_first();

        // 1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
        auto const* target_entry = history_step_target(*navigable, target_step, target);
        if (!target_entry) {
            if (target.has_value()) {
                for (auto const& child : navigable->children())
                    navigables_to_check.append(child.ptr());
            }
            continue;
        }

        // 2. If targetEntry is not navigable's current session history entry or targetEntry's document state's reload
        //    pending is true, then append navigable to results.
        if (!navigable->current_session_history_entry_is(*target_entry) || target_entry->document_state->reload_pending)
            results.append(*navigable);

        // 3. If targetEntry's document is navigable's active document, and targetEntry's document state's reload
        //    pending is false, then extend navigablesToCheck with the child navigables of navigable.
        if (navigable->active_document_is(*target_entry) && !target_entry->document_state->reload_pending) {
            for (auto const& child : navigable->children())
                navigables_to_check.append(child.ptr());
        }
    }

    // 4. Return results.
    return results;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-navigables-that-might-experience-a-cross-document-traversal
Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::get_all_navigables_that_might_experience_a_cross_document_traversal(CanonicalNavigable const& traversable, i32 target_step, Optional<HistoryStepTarget> const& target) const
{
    // 1. Let results be an empty list.
    Vector<Web::HTML::CrossProcessId> results;

    // 2. Let navigablesToCheck be « traversable ».
    Vector<CanonicalNavigable const*> navigables_to_check { &traversable };

    // 3. For each navigable of navigablesToCheck:
    while (!navigables_to_check.is_empty()) {
        auto const* navigable = navigables_to_check.take_first();

        // 1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
        auto const* target_entry = history_step_target(*navigable, target_step, target);
        if (!target_entry) {
            if (target.has_value()) {
                for (auto const& child : navigable->children())
                    navigables_to_check.append(child.ptr());
            }
            continue;
        }

        // 2. If targetEntry's document is not navigable's active document or targetEntry's document state's reload
        //    pending is true, then append navigable to results.
        if (!navigable->active_document_is(*target_entry) || target_entry->document_state->reload_pending) {
            results.append(navigable->id());
        }

        // 3. Otherwise, extend navigablesToCheck with navigable's child navigables.
        else {
            for (auto const& child : navigable->children())
                navigables_to_check.append(child.ptr());
        }
    }

    // 4. Return results.
    return results;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#getting-all-navigables-that-only-need-history-object-length/index-update
Vector<Web::HTML::CrossProcessId> TraversableSessionHistory::get_all_navigables_that_only_need_history_object_length_index_update(CanonicalNavigable const& traversable, i32 target_step, Optional<HistoryStepTarget> const& target) const
{
    // 1. Let results be an empty list.
    Vector<Web::HTML::CrossProcessId> results;

    // 2. Let navigablesToCheck be « traversable ».
    Vector<CanonicalNavigable const*> navigables_to_check { &traversable };

    // 3. For each navigable of navigablesToCheck:
    while (!navigables_to_check.is_empty()) {
        auto const* navigable = navigables_to_check.take_first();

        // 1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
        auto const* target_entry = history_step_target(*navigable, target_step, target);
        if (!target_entry) {
            if (target.has_value()) {
                results.append(navigable->id());
                for (auto const& child : navigable->children())
                    navigables_to_check.append(child.ptr());
            }
            continue;
        }

        // 2. If targetEntry is navigable's current session history entry and targetEntry's document state's reload
        //    pending is false:
        if (navigable->current_session_history_entry_is(*target_entry) && !target_entry->document_state->reload_pending) {
            // 1. Append navigable to results.
            results.append(navigable->id());

            // 2. Extend navigablesToCheck with navigable's child navigables.
            for (auto const& child : navigable->children())
                navigables_to_check.append(child.ptr());
        }
    }

    // 4. Return results.
    return results;
}

}
