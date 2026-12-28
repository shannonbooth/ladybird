/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <LibCore/Promise.h>
#include <LibWebCommon/Bindings/NavigationType.h>
#include <LibWebCommon/HTML/ApplyHistoryStep.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/NavigationSourceSnapshot.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/SessionHistory.h>
#include <LibWebView/SessionHistoryTraversalQueue.h>

namespace WebView {

// One of a run's changingNavigables: its history step job, and the changing navigable continuation the job enqueues.
// NB: The process running the job retains the rest of the continuation's state. What waits on the job looks the record
//     up again by its operation and navigable, which name it for as long as its run lasts.
struct WEBVIEW_API ChangingNavigable {
    AK_ALLOC_WITH_KMALLOC;

    ChangingNavigable(CanonicalNavigable& navigable, NonnullRefPtr<CanonicalSessionHistoryEntry> target_entry)
        : id(navigable.id())
        , target_entry(move(target_entry))
        , m_navigable(navigable.make_weak_ptr())
    {
    }

    CanonicalNavigable& navigable() const
    {
        VERIFY(m_navigable);
        return *m_navigable;
    }

    bool has_pending_job() const { return !result.has_value(); }
    bool can_cancel() const { return has_pending_job() && !switch_in_flight.has_value(); }

    Web::HTML::CrossProcessId id;

    // The process running the job retains this exact entry instead of resolving a target step against its local session
    // history projection. The run looks it up again before it is activated, and follows a sync navigation that changed
    // it (whatwg/html#12961).
    NonnullRefPtr<CanonicalSessionHistoryEntry> target_entry;
    // Whether targetEntry's document state's reload pending was true when the job claimed it, and whether that reload
    // bypasses the HTTP cache. Populating the document sets both to false.
    bool target_entry_reload_pending { false };
    bool target_entry_reload_bypasses_cache { false };
    // The URL a reload fetched in place of targetEntry's, which targetEntry takes with the reloaded document.
    Optional<URL::URL> reload_url;
    // Whether extensions were told that a traversal or a reload starts to load another document for the navigable.
    bool extensions_saw_load_start { false };
    // The target entry as the job claimed it, for the processes the job runs in.
    Web::HTML::SessionHistoryEntryDescriptor target_entry_descriptor() const;

    // Nothing more comes from the process running the job, and it counts towards completedChangeJobs.
    enum class Result {
        Activated,
        Skipped,
        Stopped,
    };
    Optional<Result> result;
    struct SwitchInFlight {
        Web::HTML::HistoryObjectLengthAndIndex history_object_length_and_index;
        Vector<Web::HTML::SessionHistoryEntryDescriptor> entries_for_navigation_api;
    };
    Optional<SwitchInFlight> switch_in_flight;

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#changing-navigable-continuation-state
    // NB: Its target entry and navigable are the record's. The process running the job reports update-only.
    RefPtr<CanonicalDocument> displayed_document;
    bool update_only { false };
    bool target_pruned_by_push { false };
    void release_resources(Web::HTML::CrossProcessId);

    // Steps 2 and 3 of afterDocumentPopulated, which the continuation applies after potential unloads.
    Web::HTML::HistoryEntryUpdates history_entry_updates;
    // Whether the process running the job holds the parser start of targetEntry's document, if it is new, until the
    // Hub releases it.
    bool hold_parser_start { false };

    // targetEntry's document, as the job's process has it.
    RefPtr<CanonicalDocument> target_document(WebContentPage const& job_page) const;

    // Step 8 of the job, populating targetEntry's document, as its parts run across processes.
    bool owns_load() const;
    RefPtr<NavigationLoader> population_loader() const;
    RefPtr<CanonicalDocument> populated_document;

private:
    WeakPtr<CanonicalNavigable> m_navigable;
};

struct HistoryStepInputs {
    Optional<Web::HTML::NavigationSourceSnapshot> source_snapshot_params;
    Web::HTML::UserNavigationInvolvement user_involvement { Web::HTML::UserNavigationInvolvement::None };
    Optional<Web::Bindings::NavigationType> navigation_type;
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step
//
// One run of the apply-the-history-step algorithm, coordinated from the UI process. The algorithm's traversal-wide
// variables live on this object; the traversable runs the per-navigable jobs in the processes hosting the documents,
// and their completions resume the algorithm at the phase that dispatched them. Each job reports to the run exactly
// once, including after its process is lost.
class WEBVIEW_API ApplyHistoryStep {
    AK_MAKE_NONCOPYABLE(ApplyHistoryStep);
    AK_MAKE_NONMOVABLE(ApplyHistoryStep);

public:
    AK_ALLOC_WITH_KMALLOC;

    ApplyHistoryStep(
        CanonicalTraversable& traversable,
        HistoryOperation& operation,
        Web::HTML::CrossProcessId operation_id,
        u64 operation_sequence_number,
        i32 step,
        bool check_for_cancelation,
        Optional<Web::HTML::CrossProcessId> initiator_to_check,
        HistoryStepInputs const&,
        Optional<TraversableSessionHistory::HistoryStepTarget>);

    void apply_the_history_step();
    // The run's operation finished. Its pending jobs end, and it calls none of its jobs from then on.
    void abandon();
    void interrupt();
    void did_push_during_traversal(CanonicalNavigable const& writer);
    void prepare_for_history_write();
    bool has_pending_destination() const;
    bool has_activated() const;
    void populate_lost_frame_document(CanonicalNavigable&);

    // The step this run committed as the current session history step, if it was the run that committed.
    Optional<i32> committed_step() const { return m_committed_step; }

    HistoryOperation& operation() const { return m_operation; }
    i32 target_step() const { return m_target_step; }
    Web::HTML::UserNavigationInvolvement user_involvement() const { return m_inputs.user_involvement; }
    Optional<Web::Bindings::NavigationType> navigation_type() const { return m_inputs.navigation_type; }
    Optional<Web::HTML::NavigationSourceSnapshot> const& source_snapshot_params() const { return m_inputs.source_snapshot_params; }

    Vector<NonnullOwnPtr<ChangingNavigable>> const& changing_navigables() const { return m_changing_navigables; }
    ChangingNavigable* changing_navigable(Web::HTML::CrossProcessId) const;

    void after_document_populated(ChangingNavigable&, bool update_only);
    void nonchanging_navigable_updated();
    // The run goes on once its continuations are processed again.
    void end_changing_navigable_job(ChangingNavigable&, ChangingNavigable::Result = ChangingNavigable::Result::Skipped);

private:
    friend class CanonicalTraversable;

    enum class Phase {
        CheckingCancelation,
        DispatchingJobs,
        WaitingForDocuments,
        WaitingForCommit,
        Committing,
        ApplyingContinuation,
        UpdatingHistory,
        Finished,
    };
    Phase m_phase { Phase::CheckingCancelation };

    void process_changing_navigable_continuations();
    i32 history_step_for_commit() const;
    bool needs_commit() const { return !m_changing_navigable_continuations.is_empty() || m_abandon_if_nothing_activated || m_completed_change_jobs == m_changing_navigables.size(); }
    void continue_after_unload_check();
    void update_nonchanging_navigables();
    void set_current_session_history_step();
    i32 append_the_claimed_target_entry_again(CanonicalNavigable&, CanonicalSessionHistoryEntry& claimed_target_entry);

    void set_ongoing_navigation_to_traversal(CanonicalNavigable&, CanonicalSessionHistoryEntry const&);
    void return_result(Web::HTML::HistoryStepResult);

    CanonicalTraversable& m_traversable;
    TraversableSessionHistory& m_session_history;

    HistoryOperation& m_operation;
    Web::HTML::CrossProcessId const m_operation_id;
    u64 const m_operation_sequence_number;

    // The algorithm's arguments.
    i32 const m_step;
    // NB: The HTML Standard spells this algorithm argument "checkForCancelation".
    bool const m_check_for_cancelation;
    Optional<Web::HTML::CrossProcessId> const m_initiator_to_check;
    HistoryStepInputs const& m_inputs;
    Optional<TraversableSessionHistory::HistoryStepTarget> m_target;

    // The algorithm's variables.
    i32 m_target_step { 0 };
    Vector<NonnullOwnPtr<ChangingNavigable>> m_changing_navigables;
    Vector<Web::HTML::CrossProcessId> m_nonchanging_navigables_that_still_need_updates;
    size_t m_completed_change_jobs { 0 };
    Vector<ChangingNavigable*> m_changing_navigable_continuations;
    bool m_abandon_if_nothing_activated { false };
    size_t m_completed_nonchanging_jobs { 0 };

    bool m_saw_push { false };
    Optional<i32> m_reclaimed_target_step;
    i32 m_commit_step { 0 };
    Optional<i32> m_committed_step;
};

}
