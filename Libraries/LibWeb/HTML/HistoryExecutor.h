/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Utf16String.h>
#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/ApplyHistoryStep.h>
#include <LibWeb/HTML/NavigationSourceSnapshot.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/Bindings/NavigationType.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>
#include <LibWebCommon/HTML/VisibilityState.h>

namespace Web::HTML {

class PendingDocument;

// NB: The state and the steps of the executor are in Bindings/Rust/src/html/history_executor.rs.
class WEB_API HistoryExecutor final : public GC::Cell {
    GC_CELL(HistoryExecutor, GC::Cell);
    GC_DECLARE_ALLOCATOR(HistoryExecutor);

public:
    struct HistoryOperationState {
        GC::Ptr<PendingDocument> pending_document {};
        Optional<CrossProcessId> local_target_navigable_id {};
        RefPtr<SessionHistoryEntry> local_target_entry {};
        GC::Ptr<GC::Function<void(HistoryOperationOutcome)>> on_complete {};
    };

    CrossProcessId request_history_operation(HistoryOperationParameters, HistoryOperationState&&);
    CrossProcessId record_history_operation(HistoryOperationState&&);
    // Takes back a requested operation the UI process has not started.
    void revoke_history_operation(CrossProcessId operation_id);
    void complete_ui_history_operation(CrossProcessId operation_id, HistoryOperationOutcome, Optional<i32> target_entry_step);

    void traverse_the_history_by_delta(int delta, DOM::Document& source_document);
    void run_ui_beforeunload_check(CrossProcessId check_id, Vector<CrossProcessId> document_ids, Optional<Utf16String> navigation_id, Optional<SessionHistoryEntryDescriptor> target_entry, Optional<UserNavigationInvolvement> user_involvement_for_navigate_event, UnloadPromptShown, GC::Ref<GC::Function<void(CheckIfUnloadingIsCanceledResult, UnloadPromptShown)>>);
    void run_ui_changing_navigable_history_job(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryDescriptor target_entry_descriptor, UserNavigationInvolvement, Optional<Bindings::NavigationType>, Optional<Utf16String> finalized_navigation_id, bool ongoing_navigation_is_traversal, HistoryStepPopulation population, GC::Ref<OnChangingNavigableHistoryStepJobComplete>);
    void populate_ui_history_entry_document(CrossProcessId operation_id, SessionHistoryEntryDescriptor target_entry_descriptor, Optional<Bindings::NavigationType>, bool ongoing_navigation_is_traversal, NavigationPopulation, GC::Ref<OnChangingNavigableHistoryStepJobComplete>);
    void resume_history_navigation_population(CrossProcessId operation_id, NavigationPopulation, GC::Ref<OnChangingNavigableHistoryStepJobComplete>);
    void apply_ui_changing_navigable_continuation(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryIdentity target_entry_identity, HistoryObjectLengthAndIndex, Vector<SessionHistoryEntryDescriptor> entries_for_navigation_api, HistoryEntryUpdates updates, bool hold_parser_start, GC::Ref<OnChangingNavigableContinuationApplied>);
    void unload_displayed_document_and_apply_ui_changing_navigable_continuation(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryIdentity target_entry_identity, HistoryObjectLengthAndIndex, Vector<SessionHistoryEntryDescriptor> entries_for_navigation_api, HistoryEntryUpdates updates, bool hold_parser_start, GC::Ref<OnChangingNavigableContinuationApplied>);
    void clear_ui_changing_navigable_ongoing_traversal(CrossProcessId operation_id, CrossProcessId navigable_id);
    // The embedder released the parser start of the document of the navigable before the document became active: the
    // continuation that activates it does not hold it.
    static void cancel_held_parser_start(CrossProcessId navigable_id, CrossProcessId document_id);

private:
    explicit HistoryExecutor(Page&);

    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ref<Page> m_page;
    GC::Ref<GC::ForeignCell> m_executor;
};

}
