/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/CheckUnloadingCanceledState.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigationParamsDescriptor.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SourceSnapshotParams.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>

GC_UNTRACED_CAPTURE(Web::HTML::HistoryEntryUpdates);
GC_UNTRACED_CAPTURE(Web::HTML::HostedNavigableState);
GC_UNTRACED_CAPTURE(Web::HTML::SessionHistoryEntryPersistedState);

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(HistoryExecutor);

// Laid out as the struct of the same name in Bindings/Rust/src/html/history_executor.rs.
struct FfiChangingNavigableHistoryJob {
    CrossProcessId navigable_id;
    SessionHistoryEntryDescriptor* target_entry_descriptor;
    Bindings::NavigationType const* navigation_type;
    FlatPtr const* finalized_navigation_id;
    GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete;
    DOM::RustFFI::UserNavigationInvolvement user_involvement;
    bool ongoing_navigation_is_traversal;
};

// Laid out as the struct of the same name in Bindings/Rust/src/html/history_executor.rs.
struct FfiChangingNavigableContinuationApplication {
    CrossProcessId navigable_id;
    CrossProcessId target_entry_document_state_id;
    FlatPtr target_entry_navigation_api_id;
    u64 script_history_length;
    u64 script_history_index;
    Vector<SessionHistoryEntryDescriptor>* entry_descriptors_for_navigation_api;
    GC::Ref<GC::Function<void(SessionHistoryEntry&)>> history_entry_updates;
    GC::Ref<OnChangingNavigableContinuationApplied> on_complete;
    bool hold_parser_start;
};

extern "C" {
// Implemented in Bindings/Rust/src/html/history_executor.rs.
GC::ForeignCell* web_rust_history_executor_create(Page&);
void web_rust_history_executor_record_history_operation(GC::ForeignCell&, PendingDocument*, CrossProcessId const* local_target_navigable_id, SessionHistoryEntry* local_target_entry, GC::Function<void(HistoryOperationOutcome)>* on_complete, CrossProcessId& operation_id);
void web_rust_history_executor_revoke_history_operation(GC::ForeignCell&, CrossProcessId const& operation_id);
void web_rust_history_executor_complete_ui_history_operation(GC::ForeignCell&, CrossProcessId const& operation_id, HistoryOperationOutcome*, i32 const* target_entry_step);
void web_rust_history_executor_run_ui_changing_navigable_history_job(GC::ForeignCell&, CrossProcessId const& operation_id, FfiChangingNavigableHistoryJob const&, u32 population);
void web_rust_history_executor_populate_ui_history_entry_document(GC::ForeignCell&, CrossProcessId const& operation_id, FfiChangingNavigableHistoryJob const&, NavigationPopulation*);
void web_rust_history_executor_resume_history_navigation_population(GC::ForeignCell&, CrossProcessId const& operation_id, CrossProcessId const& navigable_id, NavigationPopulation*, OnChangingNavigableHistoryStepJobComplete&);
void web_rust_history_executor_apply_ui_changing_navigable_continuation(GC::ForeignCell&, CrossProcessId const& operation_id, FfiChangingNavigableContinuationApplication const&);
void web_rust_history_executor_unload_displayed_document_and_apply_ui_changing_navigable_continuation(GC::ForeignCell&, CrossProcessId const& operation_id, FfiChangingNavigableContinuationApplication const&);
void web_rust_history_executor_clear_ui_changing_navigable_ongoing_traversal(GC::ForeignCell&, CrossProcessId const& operation_id, CrossProcessId const& navigable_id);
void web_rust_history_executor_cancel_held_parser_start(CrossProcessId const& navigable_id, CrossProcessId const& document_id);

// Called by Bindings/Rust/src/html/history_executor.rs.
LocalNavigable* web_html_local_navigable_with_id(CrossProcessId const*);
void web_html_history_operation_complete(GC::Function<void(HistoryOperationOutcome)>*, HistoryOperationOutcome*);
void web_html_changing_navigable_history_step_job_complete(OnChangingNavigableHistoryStepJobComplete*, ChangingNavigableHistoryStepJobDisposition const*, bool update_only, SourceSnapshotParams*);
SourceSnapshotParams* web_html_create_source_snapshot_params(DOM::Document*);
void web_html_changing_navigable_continuation_applied_without_activation(OnChangingNavigableContinuationApplied*);
GC::Function<void()>* web_html_create_changing_navigable_continuation_applied_steps(OnChangingNavigableContinuationApplied*, LocalNavigable* activated_navigable, SessionHistoryEntry* previous_entry);
SessionHistoryEntry* web_html_local_navigable_resolve_target_entry(LocalNavigable*, SessionHistoryEntry* local_target_entry, SessionHistoryEntryDescriptor*);
void web_html_local_navigable_session_history_entries_for_navigation_api(LocalNavigable*, Vector<SessionHistoryEntryDescriptor>*, SessionHistoryEntry* target_entry, void* entries, void (*append)(void* entries, SessionHistoryEntry*));
void web_html_apply_history_entry_updates(GC::Function<void(SessionHistoryEntry&)>*, SessionHistoryEntry*);
bool web_html_local_navigable_can_reuse_window_for_population(LocalNavigable*, NavigationPopulation const*);
bool web_html_local_navigable_prepare_navigation_population(LocalNavigable*, NavigationPopulation*, PendingDocument**);
RemoteNavigable* web_html_local_navigable_provisional_for(LocalNavigable*);
void web_html_local_navigable_activate_history_entry(LocalNavigable*, SessionHistoryEntry*, DOM::Document*);
void web_html_local_navigable_notify_navigation_observers_navigation_complete(LocalNavigable*);
void web_html_pending_document_id(PendingDocument*, CrossProcessId*);
bool web_html_pending_document_takes_over_window_of(PendingDocument*, DOM::Document*);
DOM::Document* web_html_pending_document_document(PendingDocument*);
DOM::Document* web_html_pending_document_take_document_for_activation(PendingDocument*);
void web_html_pending_document_discard(PendingDocument*);
}

static_assert(to_underlying(HistoryStepPopulation::None) == 0);
static_assert(to_underlying(HistoryStepPopulation::UseProvidedSource) == 1);
static_assert(to_underlying(HistoryStepPopulation::SnapshotActiveDocument) == 2);
static_assert(to_underlying(ChangingNavigableHistoryStepJobDisposition::Ready) == 0);
static_assert(to_underlying(ChangingNavigableHistoryStepJobDisposition::Skipped) == 1);

HistoryExecutor::HistoryExecutor(Page& page)
    : m_page(page)
    , m_executor(*web_rust_history_executor_create(page))
{
}

void HistoryExecutor::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_page);
    visitor.visit(m_executor);
}

CrossProcessId HistoryExecutor::request_history_operation(HistoryOperationParameters parameters, HistoryOperationState&& state)
{
    auto operation_id = record_history_operation(move(state));
    m_page->client().page_did_request_history_operation(operation_id, move(parameters));
    return operation_id;
}

CrossProcessId HistoryExecutor::record_history_operation(HistoryOperationState&& state)
{
    CrossProcessId operation_id;
    web_rust_history_executor_record_history_operation(m_executor, state.pending_document.ptr(), state.local_target_navigable_id.has_value() ? &*state.local_target_navigable_id : nullptr, state.local_target_entry.ptr(), state.on_complete.ptr(), operation_id);
    return operation_id;
}

void HistoryExecutor::revoke_history_operation(CrossProcessId operation_id)
{
    web_rust_history_executor_revoke_history_operation(m_executor, operation_id);
}

void HistoryExecutor::complete_ui_history_operation(CrossProcessId operation_id, HistoryOperationOutcome outcome, Optional<i32> target_entry_step)
{
    web_rust_history_executor_complete_ui_history_operation(m_executor, operation_id, &outcome, target_entry_step.has_value() ? &*target_entry_step : nullptr);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#traverse-the-history-by-a-delta
void HistoryExecutor::traverse_the_history_by_delta(int delta, DOM::Document& source_document)
{
    // 1. Let sourceSnapshotParams and initiatorToCheck be null.
    // 2. Let userInvolvement be "browser UI".
    // 3. If sourceDocument is given:
    // NB: sourceDocument is always given here. The UI process traverses the history for the browser UI.

    // 1. Set sourceSnapshotParams to the result of snapshotting source snapshot params given sourceDocument.
    auto source_snapshot_params = snapshot_source_snapshot_params(source_document);

    // 2. Set initiatorToCheck to sourceDocument's node navigable.
    auto initiator_to_check = source_document.navigable();

    // 3. Set userInvolvement to "none".
    // NB: The Hub supplies this as it applies the step.

    // 4. Append the following session history traversal steps to traversable:
    // NB: This page only needs a record of the operation if it gets a job.
    auto& client = m_page->client();
    client.page_did_request_history_operation(client.allocate_cross_process_id(),
        TraverseByDeltaHistoryOperationParameters {
            .delta = delta,
            .initiator_to_check = initiator_to_check->id(),
            .source_snapshot_params = create_navigation_source_snapshot(*source_snapshot_params),
        });
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
void HistoryExecutor::run_ui_beforeunload_check(CrossProcessId check_id, Vector<CrossProcessId> document_ids, Optional<Utf16String> navigation_id, Optional<SessionHistoryEntryDescriptor> target_entry_descriptor, Optional<UserNavigationInvolvement> user_involvement_for_navigate_event, UnloadPromptShown unload_prompt_shown, GC::Ref<GC::Function<void(CheckIfUnloadingIsCanceledResult, UnloadPromptShown)>> on_complete)
{
    Vector<GC::Root<LocalNavigable>> navigables;
    navigables.ensure_capacity(document_ids.size());
    for (auto document_id : document_ids) {
        // The navigating document may already have been replaced here, either by a stand-in after a crash or
        // by a document being activated when the navigation started. The navigation stays with its navigable.
        bool is_navigation_target = navigation_id.has_value() && document_id == document_ids.first();
        for (auto& navigable : all_local_navigables()) {
            if (navigable.has_been_destroyed() || &navigable.page() != m_page.ptr())
                continue;
            auto document = navigable.active_document();
            if (document && (is_navigation_target ? navigable.has_navigation_parked_for_population(*navigation_id) : document->optional_id() == document_id)) {
                navigables.append(navigable);
                break;
            }
        }
        if (is_navigation_target && navigables.is_empty())
            break;
    }

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
    // NB: Only the last page, hosting the navigating document, can continue the navigation.
    using Result = CheckIfUnloadingIsCanceledResult;
    if (navigation_id.has_value()) {
        if (navigables.is_empty() || !navigables.first()->active_window()) {
            on_complete->function()(Result::CanceledByNavigate, unload_prompt_shown);
            return;
        }
        auto& navigable = *navigables.first();
        on_complete = GC::create_function(navigable.heap(), GC::captures(navigable, navigation_id.release_value(), on_complete), [](auto& navigable, auto& navigation_id, auto& on_complete, Result result, UnloadPromptShown shown) {
            // 25.2. If unloadPromptCanceled is not "continue", or navigable's ongoing navigation is no longer navigationId:
            if (result != Result::Continue) {
                on_complete->function()(result, shown);
                return;
            }
            if (navigable.has_been_destroyed() || !navigable.active_document() || !navigable.active_window() || navigable.ongoing_navigation() != navigation_id) {
                on_complete->function()(Result::CanceledByNavigate, shown);
                return;
            }

            // 25.3. Queue a global task on the navigation and traversal task source given navigable's active
            //       window to abort a document and its descendants given navigable's active document.
            queue_global_task(Task::Source::NavigationAndTraversal, relevant_settings_object(*navigable.active_window()), GC::create_function(navigable.heap(), GC::captures(*navigable.active_document()), [](auto& document) {
                document.abort_a_document_and_its_descendants();
            }));
            on_complete->function()(result, shown);
        });
    }

    auto state = GC::Heap::the().allocate<CheckUnloadingCanceledState>(*m_page, check_id, unload_prompt_shown, on_complete);

    // The UI process sends a target entry only for step 4.3.4. The traversable may have changed hosts since then.
    if (target_entry_descriptor.has_value() && m_page->has_top_level_traversable()) {
        auto* traversable = as_if<LocalTraversableNavigable>(*m_page->top_level_traversable());
        if (traversable && !traversable->has_been_destroyed() && traversable->active_window()) {
            auto target_entry = traversable->resolve_local_session_history_entry(target_entry_descriptor.release_value());
            state->run_traversal_steps(*traversable, move(target_entry), user_involvement_for_navigate_event.value(), !navigables.is_empty());
            return;
        }
    }

    state->fire_beforeunload(navigables);
}

void HistoryExecutor::run_ui_changing_navigable_history_job(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryDescriptor target_entry_descriptor, UserNavigationInvolvement user_involvement, Optional<Bindings::NavigationType> navigation_type, Optional<Utf16String> finalized_navigation_id, bool ongoing_navigation_is_traversal, HistoryStepPopulation population, GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete)
{
    auto raw_finalized_navigation_id = finalized_navigation_id.map([](auto const& navigation_id) { return navigation_id.raw_identity(); });
    FfiChangingNavigableHistoryJob job {
        .navigable_id = navigable_id,
        .target_entry_descriptor = &target_entry_descriptor,
        .navigation_type = navigation_type.has_value() ? &*navigation_type : nullptr,
        .finalized_navigation_id = raw_finalized_navigation_id.has_value() ? &*raw_finalized_navigation_id : nullptr,
        .on_complete = on_complete,
        .user_involvement = static_cast<DOM::RustFFI::UserNavigationInvolvement>(user_involvement),
        .ongoing_navigation_is_traversal = ongoing_navigation_is_traversal,
    };
    web_rust_history_executor_run_ui_changing_navigable_history_job(m_executor, operation_id, job, to_underlying(population));
}

void HistoryExecutor::populate_ui_history_entry_document(CrossProcessId operation_id, SessionHistoryEntryDescriptor target_entry_descriptor, Optional<Bindings::NavigationType> navigation_type, bool ongoing_navigation_is_traversal, NavigationPopulation population, GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete)
{
    FfiChangingNavigableHistoryJob job {
        .navigable_id = population.navigable_id,
        .target_entry_descriptor = &target_entry_descriptor,
        .navigation_type = navigation_type.has_value() ? &*navigation_type : nullptr,
        .finalized_navigation_id = nullptr,
        .on_complete = on_complete,
        .user_involvement = static_cast<DOM::RustFFI::UserNavigationInvolvement>(population.user_involvement),
        .ongoing_navigation_is_traversal = ongoing_navigation_is_traversal,
    };
    web_rust_history_executor_populate_ui_history_entry_document(m_executor, operation_id, job, &population);
}

void HistoryExecutor::resume_history_navigation_population(CrossProcessId operation_id, NavigationPopulation population, GC::Ref<OnChangingNavigableHistoryStepJobComplete> on_complete)
{
    auto navigable_id = population.navigable_id;
    web_rust_history_executor_resume_history_navigation_population(m_executor, operation_id, navigable_id, &population, on_complete);
}

static FfiChangingNavigableContinuationApplication create_continuation_application(CrossProcessId navigable_id, SessionHistoryEntryIdentity const& target_entry_identity, HistoryObjectLengthAndIndex history_object_length_and_index, Vector<SessionHistoryEntryDescriptor>& entries_for_navigation_api, HistoryEntryUpdates updates, bool hold_parser_start, GC::Ref<OnChangingNavigableContinuationApplied> on_complete)
{
    return {
        .navigable_id = navigable_id,
        .target_entry_document_state_id = target_entry_identity.document_state_id,
        .target_entry_navigation_api_id = target_entry_identity.navigation_api_id.raw_identity(),
        .script_history_length = history_object_length_and_index.script_history_length,
        .script_history_index = history_object_length_and_index.script_history_index,
        .entry_descriptors_for_navigation_api = &entries_for_navigation_api,
        .history_entry_updates = GC::create_function(GC::Heap::the(), GC::captures(move(updates)), [](auto& updates, SessionHistoryEntry& entry) {
            apply_history_entry_updates(entry, updates);
        }),
        .on_complete = on_complete,
        .hold_parser_start = hold_parser_start,
    };
}

void HistoryExecutor::apply_ui_changing_navigable_continuation(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryIdentity target_entry_identity, HistoryObjectLengthAndIndex history_object_length_and_index, Vector<SessionHistoryEntryDescriptor> entries_for_navigation_api, HistoryEntryUpdates updates, bool hold_parser_start, GC::Ref<OnChangingNavigableContinuationApplied> on_complete)
{
    auto application = create_continuation_application(navigable_id, target_entry_identity, history_object_length_and_index, entries_for_navigation_api, move(updates), hold_parser_start, on_complete);
    web_rust_history_executor_apply_ui_changing_navigable_continuation(m_executor, operation_id, application);
}

void HistoryExecutor::unload_displayed_document_and_apply_ui_changing_navigable_continuation(CrossProcessId operation_id, CrossProcessId navigable_id, SessionHistoryEntryIdentity target_entry_identity, HistoryObjectLengthAndIndex history_object_length_and_index, Vector<SessionHistoryEntryDescriptor> entries_for_navigation_api, HistoryEntryUpdates updates, bool hold_parser_start, GC::Ref<OnChangingNavigableContinuationApplied> on_complete)
{
    auto application = create_continuation_application(navigable_id, target_entry_identity, history_object_length_and_index, entries_for_navigation_api, move(updates), hold_parser_start, on_complete);
    web_rust_history_executor_unload_displayed_document_and_apply_ui_changing_navigable_continuation(m_executor, operation_id, application);
}

void HistoryExecutor::clear_ui_changing_navigable_ongoing_traversal(CrossProcessId operation_id, CrossProcessId navigable_id)
{
    web_rust_history_executor_clear_ui_changing_navigable_ongoing_traversal(m_executor, operation_id, navigable_id);
}

void HistoryExecutor::cancel_held_parser_start(CrossProcessId navigable_id, CrossProcessId document_id)
{
    web_rust_history_executor_cancel_held_parser_start(navigable_id, document_id);
}

LocalNavigable* web_html_local_navigable_with_id(CrossProcessId const* id)
{
    return local_navigable_with_id(*id).ptr();
}

void web_html_history_operation_complete(GC::Function<void(HistoryOperationOutcome)>* on_complete, HistoryOperationOutcome* outcome)
{
    on_complete->function()(move(*outcome));
}

void web_html_changing_navigable_history_step_job_complete(OnChangingNavigableHistoryStepJobComplete* on_complete, ChangingNavigableHistoryStepJobDisposition const* disposition, bool update_only, SourceSnapshotParams* source_snapshot_params)
{
    on_complete->function()(
        disposition ? Optional<ChangingNavigableHistoryStepJobDisposition> { *disposition } : OptionalNone {},
        update_only,
        source_snapshot_params ? Optional<NavigationSourceSnapshot> { create_navigation_source_snapshot(*source_snapshot_params) } : OptionalNone {});
}

SourceSnapshotParams* web_html_create_source_snapshot_params(DOM::Document* source_document)
{
    return snapshot_source_snapshot_params(source_document).ptr();
}

void web_html_changing_navigable_continuation_applied_without_activation(OnChangingNavigableContinuationApplied* on_complete)
{
    on_complete->function()({}, {});
}

GC::Function<void()>* web_html_create_changing_navigable_continuation_applied_steps(OnChangingNavigableContinuationApplied* on_complete, LocalNavigable* activated_navigable, SessionHistoryEntry* previous_entry)
{
    Optional<HostedNavigableState> activated_navigable_state = activated_navigable->hosted_state();
    auto previous_entry_persisted_state = previous_entry ? create_session_history_entry_persisted_state(*previous_entry) : OptionalNone {};
    return GC::create_function(GC::Heap::the(), GC::captures(*on_complete, move(activated_navigable_state), move(previous_entry_persisted_state)), [](auto& on_complete, auto& activated_navigable_state, auto& previous_entry_persisted_state) {
        on_complete.function()(move(activated_navigable_state), move(previous_entry_persisted_state));
    }).ptr();
}

SessionHistoryEntry* web_html_local_navigable_resolve_target_entry(LocalNavigable* navigable, SessionHistoryEntry* local_target_entry, SessionHistoryEntryDescriptor* target_entry_descriptor)
{
    if (!local_target_entry)
        return &navigable->resolve_local_session_history_entry(move(*target_entry_descriptor)).leak_ref();

    apply_session_history_entry_descriptor_from_ui_process(*local_target_entry, *target_entry_descriptor, navigable->active_session_history_entry());
    apply_session_history_document_state_descriptor_from_ui_process(*local_target_entry->document_state(), target_entry_descriptor->document_state, navigable->active_session_history_entry());
    local_target_entry->ref();
    return local_target_entry;
}

void web_html_local_navigable_session_history_entries_for_navigation_api(LocalNavigable* navigable, Vector<SessionHistoryEntryDescriptor>* entry_descriptors, SessionHistoryEntry* target_entry, void* entries, void (*append)(void* entries, SessionHistoryEntry*))
{
    for (auto const& entry : navigable->session_history_entries_for_navigation_api_from_ui_process(move(*entry_descriptors), *target_entry))
        append(entries, entry.ptr());
}

void web_html_apply_history_entry_updates(GC::Function<void(SessionHistoryEntry&)>* updates, SessionHistoryEntry* entry)
{
    updates->function()(*entry);
}

bool web_html_local_navigable_can_reuse_window_for_population(LocalNavigable* navigable, NavigationPopulation const* population)
{
    return navigable->can_reuse_window_for_population(*population);
}

bool web_html_local_navigable_prepare_navigation_population(LocalNavigable* navigable, NavigationPopulation* population, PendingDocument** pending_document)
{
    auto prepared = navigable->prepare_navigation_population(move(*population));
    if (prepared.is_error())
        return false;
    *pending_document = prepared.release_value().ptr();
    return true;
}

RemoteNavigable* web_html_local_navigable_provisional_for(LocalNavigable* navigable)
{
    return navigable->provisional_for().ptr();
}

void web_html_local_navigable_activate_history_entry(LocalNavigable* navigable, SessionHistoryEntry* entry, DOM::Document* document)
{
    navigable->activate_history_entry(*entry, *document);
}

void web_html_local_navigable_notify_navigation_observers_navigation_complete(LocalNavigable* navigable)
{
    navigable->notify_navigation_observers_navigation_complete();
}

void web_html_pending_document_id(PendingDocument* pending_document, CrossProcessId* id)
{
    *id = pending_document->id();
}

bool web_html_pending_document_takes_over_window_of(PendingDocument* pending_document, DOM::Document* document)
{
    return pending_document->takes_over_window_of(*document);
}

DOM::Document* web_html_pending_document_document(PendingDocument* pending_document)
{
    return pending_document->document().ptr();
}

DOM::Document* web_html_pending_document_take_document_for_activation(PendingDocument* pending_document)
{
    return pending_document->take_document_for_activation().ptr();
}

void web_html_pending_document_discard(PendingDocument* pending_document)
{
    pending_document->discard();
}

}
