/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <LibWebView/ApplyHistoryStep.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/NavigationLoader.h>

namespace WebView {

ApplyHistoryStep::ApplyHistoryStep(
    CanonicalTraversable& traversable,
    HistoryOperation& operation,
    Web::HTML::CrossProcessId operation_id,
    u64 operation_sequence_number,
    i32 step,
    bool check_for_cancelation,
    Optional<Web::HTML::CrossProcessId> initiator_to_check,
    HistoryStepInputs const& inputs,
    Optional<TraversableSessionHistory::HistoryStepTarget> target)
    : m_traversable(traversable)
    , m_session_history(traversable.m_session_history)
    , m_operation(operation)
    , m_operation_id(operation_id)
    , m_operation_sequence_number(operation_sequence_number)
    , m_step(step)
    , m_check_for_cancelation(check_for_cancelation)
    , m_initiator_to_check(initiator_to_check)
    , m_inputs(inputs)
    , m_target(move(target))
{
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step
void ApplyHistoryStep::apply_the_history_step()
{
    // FIXME: 1. Assert: This is running within traversable's session history traversal queue.

    // 2. Let targetStep be the result of getting the used step given traversable and step.
    m_target_step = m_session_history.get_the_used_step(m_step);

    // 3. If initiatorToCheck is not null, then:
    if (m_initiator_to_check.has_value()) {
        // 1. Assert: sourceSnapshotParams is not null.
        // NB: A traversal with an initiator must also include its sandboxing state. Reject an incomplete request.
        if (!m_inputs.source_snapshot_params.has_value()) {
            return_result(Web::HTML::HistoryStepResult::InitiatorDisallowed);
            return;
        }

        // 2. For each navigable of get all navigables whose current session history entry will change or reload:
        //    if initiatorToCheck is not allowed by sandboxing to navigate navigable given sourceSnapshotParams, then
        //    return "initiator-disallowed".
        auto initiator = m_traversable.find(*m_initiator_to_check);
        // NB: sourceSnapshotParams's sandboxing flags are its source document's, which the UI process holds too.
        Web::InitiatorSourceSnapshot source_snapshot_params {
            .sandboxing_flags = m_inputs.source_snapshot_params->sandboxing_flags,
            .has_transient_activation = m_inputs.source_snapshot_params->has_transient_activation,
        };
        if (initiator.has_value())
            source_snapshot_params.sandboxing_flags |= initiator->active_document().active_sandboxing_flag_set();
        for (auto& navigable : m_session_history.get_all_navigables_whose_current_session_history_entry_will_change_or_reload(m_traversable, m_target_step, m_target)) {
            // NB: A removed initiator is no longer related to any navigable in the canonical tree. Apply the sandboxed
            //     navigation flag instead of treating the missing relationship as permission.
            auto allowed = initiator.has_value()
                ? initiator->allowed_by_sandboxing_to_navigate(navigable, source_snapshot_params)
                : !has_flag(source_snapshot_params.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedNavigation);
            if (!allowed) {
                return_result(Web::HTML::HistoryStepResult::InitiatorDisallowed);
                return;
            }
        }
    }

    // 4. Let navigablesCrossingDocuments be the result of getting all navigables that might experience a
    //    cross-document traversal given traversable and targetStep.
    auto navigables_crossing_documents = m_session_history.get_all_navigables_that_might_experience_a_cross_document_traversal(m_traversable, m_target_step, m_target);

    // 5. If checkForCancelation is true, and the result of checking if unloading is canceled given
    //    navigablesCrossingDocuments, traversable, targetStep, and userInvolvement is not "continue", then return
    //    that result.
    if (!m_check_for_cancelation) {
        continue_after_unload_check();
        return;
    }

    m_traversable.check_if_unloading_is_canceled(*this, move(navigables_crossing_documents),
        [this](Web::HTML::CheckIfUnloadingIsCanceledResult result) {
            switch (result) {
            case Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByBeforeUnload:
                return_result(Web::HTML::HistoryStepResult::CanceledByBeforeUnload);
                return;
            case Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByNavigate:
                return_result(Web::HTML::HistoryStepResult::CanceledByNavigate);
                return;
            case Web::HTML::CheckIfUnloadingIsCanceledResult::Continue:
                continue_after_unload_check();
                return;
            }
        });
}

void ApplyHistoryStep::continue_after_unload_check()
{
    // 6. Let changingNavigables be the result of get all navigables whose current session history entry will change
    //    or reload given traversable and targetStep.
    auto changing_navigables = m_session_history.get_all_navigables_whose_current_session_history_entry_will_change_or_reload(m_traversable, m_target_step, m_target);

    // AD-HOC: Unconditionally populating a document here could unload and re-navigate a frame because an unrelated
    //         navigable was created or destroyed, which no other engine does. So an update for a navigable's creation
    //         or destruction leaves a navigable alone if a navigation has claimed it, or if the update would change its
    //         document. A navigable its creation marked as traversing is the exception: it populates the entry its
    //         nested history kept. See https://github.com/whatwg/html/issues/12724.
    if (!m_inputs.navigation_type.has_value()) {
        changing_navigables.remove_all_matching([&](CanonicalNavigable const& navigable) {
            if (navigable.has_outstanding_history_load())
                return true;
            auto const& target_entry = *m_session_history.history_step_target(navigable, m_target_step, m_target);
            auto crosses_documents = !navigable.active_document_is(target_entry) || target_entry.document_state->reload_pending;
            auto const* claim = navigable.ongoing_navigation().get_pointer<OngoingTraversal>();
            return navigable.ongoing_navigation_id().has_value() || (crosses_documents && (!claim || claim->operation_id != m_operation_id));
        });
    }

    // A write in a different frame must not claim a load whose document has yet to arrive.
    if (m_inputs.navigation_type == Web::Bindings::NavigationType::Push || m_inputs.navigation_type == Web::Bindings::NavigationType::Replace) {
        changing_navigables.remove_all_matching([&](CanonicalNavigable const& frame) {
            return frame.has_outstanding_history_load() && !frame.active_document_is(*m_session_history.history_step_target(frame, m_target_step, m_target));
        });
    }

    // 7. Let nonchangingNavigablesThatStillNeedUpdates be the result of getting all navigables that only need
    //    history object length/index update given traversable and targetStep.
    m_nonchanging_navigables_that_still_need_updates = m_session_history.get_all_navigables_that_only_need_history_object_length_index_update(m_traversable, m_target_step, m_target);

    CanonicalTraversable::ChildLoadingScope loading_scope(m_traversable);

    m_phase = Phase::DispatchingJobs;
    // 8. For each navigable of changingNavigables:
    for (auto& navigable : changing_navigables) {
        // 1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
        auto* target_entry = m_session_history.history_step_target(navigable, m_target_step, m_target);
        VERIFY(target_entry);

        if (m_inputs.navigation_type == Web::Bindings::NavigationType::Traverse || m_inputs.navigation_type == Web::Bindings::NavigationType::Reload)
            m_traversable.cancel_outstanding_job(navigable);
        m_changing_navigables.append(make<ChangingNavigable>(navigable, *target_entry));
        auto& changing_navigable = *m_changing_navigables.last();

        // 2. Set navigable's current session history entry to targetEntry.
        navigable.set_current_session_history_entry(target_entry);

        // 3. If targetEntry's document is not navigable's active document, then queue a global task on the navigation
        //    and traversal task source of navigable's active window to run these steps:
        // AD-HOC: Wait for a traversal to reach step 14.12 so Stop and missing documents can abort the event.
        if (!navigable.active_document_is(*target_entry) && m_inputs.navigation_type != Web::Bindings::NavigationType::Traverse)
            m_traversable.queue_navigation_api_state_clear_task(*this, changing_navigable);

        // 4. Set navigable's ongoing navigation to "traversal".
        set_ongoing_navigation_to_traversal(navigable, *target_entry);
    }

    // 9. Let totalChangeJobs be the size of changingNavigables.
    // 10. Let completedChangeJobs be 0.
    // 11. Let changingNavigableContinuations be an empty queue of changing navigable continuation states.
    // NB: The job count is the vector size and the run owns the counter and queue.

    // 12. For each navigable of changingNavigables, queue a global task on the navigation and traversal task source of
    //     navigable's active window to run the steps:
    for (auto& changing_navigable : m_changing_navigables) {
        // A synchronous replacement shares the document state of the reload that is already fetching.
        changing_navigable->target_entry_reload_pending = changing_navigable->target_entry->document_state->reload_pending && !changing_navigable->navigable().has_outstanding_history_load();
        changing_navigable->target_entry_reload_bypasses_cache = changing_navigable->target_entry->document_state->reload_bypasses_cache;
        changing_navigable->displayed_document = changing_navigable->navigable().active_document();
        if (!m_traversable.run_changing_navigable_history_step_job(*this, *changing_navigable))
            end_changing_navigable_job(*changing_navigable);
        else if (!changing_navigable->has_pending_job())
            break;
    }

    if (m_phase == Phase::Finished)
        return;
    m_phase = Phase::WaitingForDocuments;
    // 13. Let navigablesThatMustWaitBeforeHandlingSyncNavigation be an empty set.
    // NB: A commit holds the writer through activation, so every navigable waits during a switch.
    m_traversable.request_history_commit(m_operation);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step
// 12.8. In both cases, let afterDocumentPopulated be the following steps:
// NB: The process running the job reports whether changingNavigableContinuation is update-only: Step 4 of the job made
//     it so, or populating targetEntry's document created none.
void ApplyHistoryStep::after_document_populated(ChangingNavigable& changing_navigable_continuation, bool update_only)
{
    // 1. If targetEntry's document is null, then set changingNavigableContinuation's update-only to true.
    changing_navigable_continuation.update_only = update_only;

    if (!update_only && changing_navigable_continuation.populated_document) {
        if (auto loader = changing_navigable_continuation.population_loader())
            changing_navigable_continuation.history_entry_updates = loader->history_entry_updates();
        if (auto const& reload_url = changing_navigable_continuation.reload_url; reload_url.has_value()) {
            auto& updates = changing_navigable_continuation.history_entry_updates;
            if (!updates.url.has_value())
                updates.url = *reload_url;
            updates.clear_classic_history_api_state = true;
        }
        auto const& target_document = *changing_navigable_continuation.populated_document;
        auto const& old_origin = changing_navigable_continuation.target_entry->document_state->origin;

        // 2. If targetEntry's document's origin is not same origin with oldOrigin, then set targetEntry's classic history
        //    API state to StructuredSerializeForStorage(null).
        if (target_document.origin() != old_origin)
            changing_navigable_continuation.history_entry_updates.clear_classic_history_api_state = true;

        // 3. If all of the following are true:
        //     - navigable's parent is null;
        //     - targetEntry's document's browsing context is not an auxiliary browsing context whose opener browsing
        //       context is non-null; and
        //     - targetEntry's document's origin is not same origin with oldOrigin,
        //    then set targetEntry's document state's navigable target name to the empty string.
        if (!changing_navigable_continuation.navigable().parent()
            && !(target_document.browsing_context().is_auxiliary() && target_document.browsing_context().opener_browsing_context())
            && target_document.origin() != old_origin) {
            changing_navigable_continuation.history_entry_updates.clear_navigable_target_name = true;
        }
    }

    // 4. Enqueue changingNavigableContinuation on changingNavigableContinuations.
    m_changing_navigable_continuations.append(&changing_navigable_continuation);
    m_traversable.request_history_commit(m_operation);
}

void ApplyHistoryStep::end_changing_navigable_job(ChangingNavigable& changing_navigable, ChangingNavigable::Result result)
{
    auto& navigable = changing_navigable.navigable();
    VERIFY(changing_navigable.has_pending_job());
    if (result == ChangingNavigable::Result::Skipped && m_inputs.navigation_type == Web::Bindings::NavigationType::Traverse
        && navigable.parent() && !changing_navigable.update_only && changing_navigable.population_loader()) {
        result = ChangingNavigable::Result::Stopped;
        // The old host has unloaded the frame, so the next traversal needs a stand-in.
        auto page = navigable.reporting_page();
        if (navigable.is_being_handed_over() && !changing_navigable.displayed_document->unload_counter() && page && page->is_open())
            m_traversable.recover_failed_frame_handoff(m_operation, navigable);
    }
    auto const* claim = navigable.ongoing_navigation().get_pointer<OngoingTraversal>();
    // AD-HOC: Failed activation restores the displayed entry, not an unactivated joint-step target.
    if (result != ChangingNavigable::Result::Activated && (!claim || claim->operation_id == m_operation_id)
        && navigable.current_session_history_entry_is(*changing_navigable.target_entry)
        && (!changing_navigable.displayed_document || &navigable.active_document() == changing_navigable.displayed_document)) {
        navigable.set_current_session_history_entry(navigable.active_session_history_entry());
        if (auto page = m_traversable.page_hosting(navigable); page && page->is_open())
            page->async_restore_current_history_entry(m_operation_id, changing_navigable.id);
    }
    changing_navigable.result = result;
    m_traversable.did_end_history_job(m_operation, changing_navigable);
    changing_navigable.release_resources(m_operation_id);

    m_changing_navigable_continuations.remove_first_matching([&](auto* continuation) { return continuation == &changing_navigable; });
    if (changing_navigable.switch_in_flight.has_value() && m_phase == Phase::ApplyingContinuation)
        m_phase = Phase::WaitingForDocuments;

    // 14.13.6. Increment completedChangeJobs.
    // NB: Also for a job that ends without its continuation being applied.
    m_completed_change_jobs++;
}

void ChangingNavigable::release_resources(Web::HTML::CrossProcessId operation_id)
{
    auto& frame = navigable();
    // NB: A load that extensions saw start ends with an error if its document does not become active.
    if (exchange(extensions_saw_load_start, false))
        ExtensionWebNavigation::navigation_did_fail(frame, reload_url.value_or(target_entry->url));
    if (owns_load()) {
        auto loader = move(frame.m_outstanding_history_load->loader);
        frame.m_outstanding_history_load.clear();
        if (loader) {
            loader->cancel();
            loader->reclaim_response_body_after_failed_handoff();
        }
    }
    if (auto document = move(populated_document))
        frame.abandon_populated_document(target_entry->document_state, *document);
    frame.clear_ongoing_navigation_traversal(operation_id);
    frame.end_handoff(operation_id);
}

// NB: The page each update was sent to owes its reply, so an update completes once.
void ApplyHistoryStep::nonchanging_navigable_updated()
{
    // 18.4. Increment completedNonchangingJobs.
    m_completed_nonchanging_jobs++;

    // 19. Wait for completedNonchangingJobs to equal totalNonchangingJobs.
    if (m_completed_nonchanging_jobs == m_nonchanging_navigables_that_still_need_updates.size())
        set_current_session_history_step();
}

// AD-HOC: A push can remove a loading iframe's destination in either direction (whatwg/html#12961).
void ApplyHistoryStep::did_push_during_traversal(CanonicalNavigable const& writer)
{
    if (m_inputs.navigation_type != Web::Bindings::NavigationType::Traverse)
        return;

    m_saw_push = true;
    for (auto& item : m_changing_navigables) {
        auto& job = *item;
        if (!job.can_cancel() || job.target_entry_reload_pending || !job.owns_load() || job.target_pruned_by_push)
            continue;
        auto& frame = job.navigable();
        auto const* traversal = frame.ongoing_navigation().get_pointer<OngoingTraversal>();
        if (!frame.parent() || !traversal || traversal->operation_id != m_operation_id)
            continue;
        auto entries = m_session_history.get_session_history_entries(frame);
        if (!entries.has_value() || any_of(*entries, [&](auto const& entry) {
                return entry->document_state == job.target_entry->document_state && entry->navigation_api_key == job.target_entry->navigation_api_key;
            }))
            continue;

        // An iframe's own synchronous push can supersede its Forward before the request starts.
        if (&writer == &frame && !job.population_loader()) {
            end_changing_navigable_job(job);
            continue;
        }

        // The push owns the history position. Only this frame's load survives.
        frame.set_current_session_history_entry(frame.active_session_history_entry());
        job.target_pruned_by_push = true;
    }
    m_traversable.request_history_commit(m_operation);
    if (m_committed_step.has_value())
        m_traversable.settle_history_selection(m_operation, true);
}

void ApplyHistoryStep::prepare_for_history_write()
{
    if (!has_activated() || m_committed_step.has_value() || m_inputs.navigation_type != Web::Bindings::NavigationType::Traverse)
        return;
    m_committed_step = m_session_history.get_the_used_step(m_target_step);
    m_session_history.set_current_session_history_step(*m_committed_step);
}

bool ApplyHistoryStep::has_pending_destination() const
{
    return any_of(m_changing_navigables, [](auto const& job) {
        return job->has_pending_job() && !job->target_pruned_by_push;
    });
}

bool ApplyHistoryStep::has_activated() const
{
    return any_of(m_changing_navigables, [](auto const& job) {
        return job->result == ChangingNavigable::Result::Activated && !job->target_pruned_by_push;
    });
}

// Only the frame whose document was lost needs a replacement.
void ApplyHistoryStep::populate_lost_frame_document(CanonicalNavigable& frame)
{
    m_target_step = m_step;
    m_target = TraversableSessionHistory::HistoryStepTarget { frame.id(), frame.active_session_history_entry() };
    m_phase = Phase::DispatchingJobs;
    frame.set_ongoing_navigation_to_traversal(m_operation_id);
    m_changing_navigables.append(make<ChangingNavigable>(frame, *frame.active_session_history_entry()));
    auto& job = *m_changing_navigables.last();
    job.displayed_document = frame.active_document();
    job.target_entry_reload_pending = true;
    auto started = m_traversable.run_changing_navigable_history_step_job(*this, job);
    if (m_phase == Phase::Finished)
        return;
    m_phase = Phase::WaitingForDocuments;
    if (!started) {
        end_changing_navigable_job(job);
        m_traversable.request_history_commit(m_operation);
    }
}

i32 ApplyHistoryStep::history_step_for_commit() const
{
    auto step = m_reclaimed_target_step.value_or(m_target_step);
    // AD-HOC: Independent writes can move the position while documents load (whatwg/html#12576).
    if (!m_inputs.navigation_type.has_value() || m_inputs.navigation_type == Web::Bindings::NavigationType::Reload
        || m_committed_step.has_value() || (m_saw_push && !has_activated() && m_completed_change_jobs == m_changing_navigables.size()))
        step = m_session_history.current_step();
    return m_session_history.get_the_used_step(step);
}

void ApplyHistoryStep::process_changing_navigable_continuations()
{
    VERIFY(m_phase == Phase::WaitingForDocuments || m_phase == Phase::WaitingForCommit);
    m_phase = Phase::Committing;

    // AD-HOC: Wait for an irreversible switch before settling a browser interruption.
    if (m_abandon_if_nothing_activated) {
        if (!any_of(m_changing_navigables, [](auto const& job) { return job->result == ChangingNavigable::Result::Activated; })) {
            m_traversable.finish_history_operation(m_operation_id);
            return;
        }

        m_abandon_if_nothing_activated = false;
    }

    // 14. While completedChangeJobs does not equal totalChangeJobs:
    while (m_completed_change_jobs != m_changing_navigables.size()) {
        // NOTE: Synchronous navigations that are intended to take place before this traversal jump the queue at this
        //       point, so they can be added to the correct place in traversable's session history entries before this
        //       traversal potentially unloads their document. More details can be found here:
        //       https://html.spec.whatwg.org/multipage/browsing-the-web.html#sync-navigation-steps-queue-jumping-examples
        // AD-HOC: Writes run at their own queue positions while the documents load (whatwg/html#12576).
        // FIXME: 1. If traversable's running nested apply history step is false:
        // FIXME: 1. While traversable's session history traversal queue's algorithm set contains one or more synchronous
        //           navigation steps with a target navigable not contained in navigablesThatMustWaitBeforeHandlingSyncNavigation:
        // FIXME: 1. Let steps be the first item in traversable's session history traversal queue's algorithm set that is
        //           synchronous navigation steps with a target navigable not contained in navigablesThatMustWaitBeforeHandlingSyncNavigation.
        // FIXME: 2. Remove steps from traversable's session history traversal queue's algorithm set.
        // FIXME: 3. Set traversable's running nested apply history step to true.
        // FIXME: 4. Run steps.
        // FIXME: 5. Set traversable's running nested apply history step to false.
        // 2. Let changingNavigableContinuation be the result of dequeuing from changingNavigableContinuations.
        // 3. If changingNavigableContinuation is nothing, then continue.
        if (m_changing_navigable_continuations.is_empty()) {
            m_phase = Phase::WaitingForDocuments;
            if (!any_of(m_changing_navigables, [](auto const& job) { return job->owns_load(); }))
                return;
            m_traversable.yield_history_queue(m_operation);
            return;
        }
        auto& changing_navigable_continuation = *m_changing_navigable_continuations.take_first();

        // NB: targetStep was computed before the asynchronous parts of this algorithm. Re-normalize it in case a
        //     child navigable's removal made it unused meanwhile.
        auto continuation_step = changing_navigable_continuation.target_pruned_by_push
            ? m_session_history.current_step()
            : history_step_for_commit();
        auto target_step = m_session_history.get_the_used_step(continuation_step);

        auto& navigable = changing_navigable_continuation.navigable();

        // AD-HOC: Revalidate the claimed slot after synchronous navigations (whatwg/html#12961).
        if (changing_navigable_continuation.owns_load()) {
            auto const* claim = navigable.ongoing_navigation().get_pointer<OngoingTraversal>();
            if (!claim || claim->operation_id != m_operation_id || &navigable.active_document() != changing_navigable_continuation.displayed_document) {
                end_changing_navigable_job(changing_navigable_continuation, ChangingNavigable::Result::Stopped);
                continue;
            }
        }
        auto entry_step = m_target.has_value() ? changing_navigable_continuation.target_entry->step : target_step;
        auto const& displayed = navigable.active_session_history_entry();
        if (changing_navigable_continuation.target_pruned_by_push) {
            if (changing_navigable_continuation.update_only || !changing_navigable_continuation.populated_document
                || navigable.current_session_history_entry() != displayed) {
                end_changing_navigable_job(changing_navigable_continuation);
                continue;
            }

            // Project the incoming entry for WebContent without publishing it until activation succeeds.
            auto& target = *changing_navigable_continuation.target_entry;
            // The pushed history no longer contains the incoming document's previous child visits.
            target.document_state->nested_histories.clear();
            VERIFY(m_session_history.replace_session_history_entry(navigable, *displayed, target));
            entry_step = target.step;
        } else if (auto* target_entry = m_inputs.navigation_type == Web::Bindings::NavigationType::Push
                ? m_session_history.get_the_target_history_entry(navigable, entry_step)
                : m_session_history.history_step_target(navigable, entry_step, m_target)) {
            NonnullRefPtr claimed_target_entry = changing_navigable_continuation.target_entry;
            auto is_in_claimed_slot = target_entry->document_state == claimed_target_entry->document_state
                && target_entry->navigation_api_key == claimed_target_entry->navigation_api_key;
            if (is_in_claimed_slot) {
                // NB: The job follows a replacement, so that the entry recorded as the navigable's active one is the
                //     entry as the session history has it.
                changing_navigable_continuation.target_entry = *target_entry;
            } else if (navigable.parent() && m_inputs.navigation_type == Web::Bindings::NavigationType::Traverse) {
                // A stale frame must not discard a sibling's ready continuation.
                end_changing_navigable_job(changing_navigable_continuation);
                continue;
            } else if (m_inputs.navigation_type == Web::Bindings::NavigationType::Traverse || m_inputs.navigation_type == Web::Bindings::NavigationType::Reload) {
                return_result(Web::HTML::HistoryStepResult::Applied);
                return;
            } else if (m_inputs.navigation_type == Web::Bindings::NavigationType::Push) {
                target_step = append_the_claimed_target_entry_again(navigable, *claimed_target_entry);
                entry_step = target_step;
            }
        }

        // 7. Let (scriptHistoryLength, scriptHistoryIndex) be the result of getting the history object length and
        //    index given traversable and targetStep.
        auto history_object_length_and_index = changing_navigable_continuation.target_pruned_by_push
            ? m_session_history.projected_history_length_and_index(target_step)
            : m_session_history.get_the_history_object_length_and_index(target_step);

        // 8. Append navigable to navigablesThatMustWaitBeforeHandlingSyncNavigation.
        // NB: The queue already excludes other writes during this commit.

        // 9. Let entriesForNavigationAPI be the result of getting session history entries for the navigation API
        //    given navigable and targetStep.
        auto entries_for_navigation_api = m_session_history.get_session_history_entries_for_the_navigation_api(navigable, *changing_navigable_continuation.target_entry);
        if (changing_navigable_continuation.target_pruned_by_push)
            VERIFY(m_session_history.replace_session_history_entry(navigable, *changing_navigable_continuation.target_entry, *displayed));
        if (!entries_for_navigation_api.has_value()) {
            // AD-HOC: The canonical mirror is reconciling the navigable, so its continuation cannot be applied.
            end_changing_navigable_job(changing_navigable_continuation);
            continue;
        }

        m_phase = Phase::ApplyingContinuation;
        changing_navigable_continuation.switch_in_flight = ChangingNavigable::SwitchInFlight {
            .history_object_length_and_index = history_object_length_and_index,
            .entries_for_navigation_api = entries_for_navigation_api.release_value(),
        };

        // FIXME: 10. Let stickyActivationToCarryOver be false.

        // 11. If changingNavigableContinuation's update-only is true, or targetEntry's document is displayedDocument:
        auto target_document = changing_navigable_continuation.target_document(*m_traversable.changing_job_endpoint(changing_navigable_continuation));
        if (changing_navigable_continuation.update_only || target_document == changing_navigable_continuation.displayed_document) {
            // 1. Set navigable's ongoing navigation to null.
            // NB: The canonical traversal claim is released when the continuation is applied. The queued task mirrors
            //     the null transition into the process-local projection.

            // 2. Queue a global task on the navigation and traversal task source given navigable's active window to
            //    perform afterPotentialUnloads.
            m_traversable.send_changing_navigable_continuation_task(m_operation, changing_navigable_continuation);
        }
        // 12. Otherwise:
        else {
            // 1. Assert: navigationType is not null.
            // AD-HOC: Except for a navigable created by a document repopulated for its entry, which displays its initial
            //         about:blank until an update for a navigable's creation or destruction restores the entry its nested
            //         history kept. See https://github.com/whatwg/html/issues/12724.
            VERIFY(m_inputs.navigation_type.has_value() || navigable.active_document().is_initial_about_blank());

            // FIXME: 2. If all of the following are true:
            //           - displayedDocument's relevant global object has sticky activation;
            //           - displayedDocument's origin is same origin with targetEntry's document's origin;
            //           - targetEntry's document's was created via cross-origin redirects is false; and
            //           - navigationType is "reload", or both of the following are true:
            //             - targetEntry's document state's initiator origin is not null and is same origin with targetEntry's document's origin; and
            //             - targetEntry's document state's was created via cross-origin redirects is false,
            //           then set stickyActivationToCarryOver to true.

            // 3. Deactivate displayedDocument, given userInvolvement, targetEntry, navigationType, and
            //    afterPotentialUnloads.
            if (m_inputs.navigation_type == Web::Bindings::NavigationType::Traverse)
                m_traversable.queue_navigation_api_state_clear_task(*this, changing_navigable_continuation);
            m_traversable.deactivate_a_document_for_cross_document_navigation(m_operation, changing_navigable_continuation);
        }
        return;
    }

    // AD-HOC: Keep the old step if the top-level load or the only attempted handoff failed.
    if (m_inputs.navigation_type == Web::Bindings::NavigationType::Traverse) {
        auto* top = changing_navigable(m_traversable.id());
        auto failed_handoff = any_of(m_changing_navigables, [](auto const& job) { return job->result == ChangingNavigable::Result::Stopped; })
            && !any_of(m_changing_navigables, [](auto const& job) { return job->result == ChangingNavigable::Result::Activated; });
        if (failed_handoff || (top && top->update_only && !m_traversable.active_document_is(*top->target_entry))) {
            m_abandon_if_nothing_activated = true;
            m_traversable.finish_history_operation(m_operation_id);
            return;
        }
    }

    m_phase = Phase::UpdatingHistory;
    update_nonchanging_navigables();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation
i32 ApplyHistoryStep::append_the_claimed_target_entry_again(CanonicalNavigable& navigable, CanonicalSessionHistoryEntry& claimed_target_entry)
{
    // 9.1. Clear the forward session history of traversable.
    // 9.2. Set targetStep to traversable's current session history step + 1.
    // 9.3. Set historyEntry's step to targetStep.
    // 9.4. Append historyEntry to targetEntries.
    auto target_step = m_session_history.push_session_history_entry(navigable, claimed_target_entry);

    m_reclaimed_target_step = target_step;

    // The push also took the navigable's current session history entry over.
    navigable.set_current_session_history_entry(claimed_target_entry);
    return target_step;
}

void ApplyHistoryStep::update_nonchanging_navigables()
{
    // AD-HOC: The initial walk misses live descendants of stopped frames and same-document changes.
    m_traversable.for_each_in_inclusive_subtree([&](CanonicalNavigable& frame) {
        auto* job = changing_navigable(frame.id());
        if ((!job || job->target_pruned_by_push || job->result == ChangingNavigable::Result::Stopped || job->update_only)
            && (!frame.ongoing_navigation().has<OngoingTraversal>() || frame.has_outstanding_history_load())
            && !m_nonchanging_navigables_that_still_need_updates.contains_slow(frame.id()))
            m_nonchanging_navigables_that_still_need_updates.append(frame.id());
        return IterationDecision::Continue;
    });

    // 15. Let totalNonchangingJobs be the size of nonchangingNavigablesThatStillNeedUpdates.
    // 16. Let completedNonchangingJobs be 0.
    // NB: The job count is the vector size and the run owns the counter.

    // NB: targetStep is re-normalized once more; the continuation loop can have removed child navigables.
    m_commit_step = history_step_for_commit();

    // 17. Let (scriptHistoryLength, scriptHistoryIndex) be the result of getting the history object length and index
    //     given traversable and targetStep.
    auto history_object_length_and_index = m_session_history.get_the_history_object_length_and_index(m_commit_step);

    // 18. For each navigable of nonchangingNavigablesThatStillNeedUpdates, queue a global task on the navigation and
    //     traversal task source given navigable's active window to run the steps:
    for (auto navigable_id : m_nonchanging_navigables_that_still_need_updates) {
        if (!m_traversable.update_nonchanging_navigable_history_step_state(*this, navigable_id, history_object_length_and_index))
            m_completed_nonchanging_jobs++;
    }

    // 19. Wait for completedNonchangingJobs to equal totalNonchangingJobs.
    if (m_completed_nonchanging_jobs == m_nonchanging_navigables_that_still_need_updates.size())
        set_current_session_history_step();
}

void ApplyHistoryStep::set_current_session_history_step()
{
    // 20. Set traversable's current session history step to targetStep.
    auto used_target_step = m_session_history.get_the_used_step(m_commit_step);
    m_session_history.set_current_session_history_step(used_target_step);
    // A later push can move the tab after this traversal committed its own step.
    if (!m_committed_step.has_value())
        m_committed_step = used_target_step;

    // 21. Return "applied".
    return_result(Web::HTML::HistoryStepResult::Applied);
}

void ApplyHistoryStep::interrupt()
{
    if (m_phase == Phase::CheckingCancelation) {
        m_traversable.finish_history_operation(m_operation_id);
        return;
    }
    // The history length and index updates already in flight must finish exactly once.
    if (m_phase == Phase::UpdatingHistory || m_phase == Phase::Finished)
        return;

    m_abandon_if_nothing_activated = true;
    for (auto& job : m_changing_navigables) {
        if (!job->can_cancel() || !job->owns_load())
            continue;
        if (!m_changing_navigable_continuations.contains_slow(job.ptr()))
            end_changing_navigable_job(*job, ChangingNavigable::Result::Stopped);
    }
    m_traversable.request_history_commit(m_operation);
}

void ApplyHistoryStep::abandon()
{
    m_phase = Phase::Finished;
    for (auto& changing_navigable : m_changing_navigables) {
        if (!changing_navigable->has_pending_job())
            continue;
        auto navigable = m_traversable.find(changing_navigable->id);
        if (!navigable.has_value())
            continue;
        // Discarding an operation must not start recovery for the jobs it abandons.
        end_changing_navigable_job(*changing_navigable, ChangingNavigable::Result::Stopped);
    }
}

void ApplyHistoryStep::return_result(Web::HTML::HistoryStepResult result)
{
    m_traversable.finish_history_operation(m_operation_id, result);
}

// The document the job populated, or the one targetEntry's document state holds if the job's process hosts it.
RefPtr<CanonicalDocument> ChangingNavigable::target_document(WebContentPage const& job_page) const
{
    if (populated_document)
        return populated_document;
    if (auto const& document = target_entry->document_state->document; document && document->host().ptr() == &job_page)
        return document;
    return {};
}

bool ChangingNavigable::owns_load() const
{
    return m_navigable && m_navigable->m_outstanding_history_load.has_value() && &m_navigable->m_outstanding_history_load->job == this;
}

RefPtr<NavigationLoader> ChangingNavigable::population_loader() const
{
    return owns_load() ? m_navigable->m_outstanding_history_load->loader : nullptr;
}

Web::HTML::SessionHistoryEntryDescriptor ChangingNavigable::target_entry_descriptor() const
{
    auto descriptor = target_entry->descriptor();
    descriptor.document_state.reload_pending = target_entry_reload_pending;
    descriptor.document_state.reload_bypasses_cache = target_entry_reload_bypasses_cache;
    return descriptor;
}

void ApplyHistoryStep::set_ongoing_navigation_to_traversal(CanonicalNavigable& navigable, CanonicalSessionHistoryEntry const& target_entry)
{
    // AD-HOC: As in browsers, a push or replace leaves the ongoing navigation alone: a newer navigation goes on, and
    //         commits after it. So does a same-document traversal, where the spec sets "traversal" and so drops the
    //         navigation. See https://github.com/whatwg/html/issues/12581.
    // NB: An update for a navigable's creation or destruction changes the document of no navigable but one its creation
    //     already marked as traversing.
    if (m_inputs.navigation_type != Web::Bindings::NavigationType::Traverse && m_inputs.navigation_type != Web::Bindings::NavigationType::Reload)
        return;
    if (navigable.active_document_is(target_entry) && !target_entry.document_state->reload_pending)
        return;

    // AD-HOC: A navigation admitted after a reload goes on, as the newest, and the reload leaves the navigable to it,
    //         its target entry being current already. A traversal that crosses documents has made current an entry
    //         whose document only it activates, and aborts the navigation, as specified. The specification's traversal
    //         queue does not model Ladybird's independently admitted UI-process navigations.
    //         See https://github.com/whatwg/html/issues/12581.
    if (m_inputs.navigation_type == Web::Bindings::NavigationType::Reload) {
        auto ongoing_navigation_id = navigable.ongoing_navigation_id();
        auto ongoing_navigation = ongoing_navigation_id.has_value() ? navigable.navigation_with_id(*ongoing_navigation_id) : nullptr;
        if (ongoing_navigation && ongoing_navigation->sequence_number > m_operation_sequence_number)
            return;
    }

    // The marker cancels navigation-start requests that arrive while this operation is on the traversal queue, matching
    // navigate()'s "if navigable's ongoing navigation is 'traversal', then return".
    navigable.set_ongoing_navigation_to_traversal(m_operation_id);
}

ChangingNavigable* ApplyHistoryStep::changing_navigable(Web::HTML::CrossProcessId navigable_id) const
{
    auto it = m_changing_navigables.find_if([&](auto const& changing_navigable) { return changing_navigable->id == navigable_id; });
    return it == m_changing_navigables.end() ? nullptr : it->ptr();
}

}
