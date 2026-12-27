/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;
use std::rc::Rc;

use ak::Utf16String;
use libgc_api::visitor::EdgeStores;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, MarkedVec, Trace, Visitor, Vm,
};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::node_classes;
use libweb_rust::dom::node_directory::unique_id_of;
use libweb_rust::html::document_state::DocumentState;
use libweb_rust::html::navigable::{OngoingNavigation, UserNavigationInvolvement};
use libweb_rust::html::session_history_entry::SessionHistoryEntry;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::promise::{TaskSource, queue_a_global_task, queue_a_task, queue_a_task_with_document};
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::html::history_step_application::update_document_for_history_step_application;
use crate::html::navigable::CppNavigable;
use crate::html::navigation::navigation_type_from_u8;
use crate::html::navigation_type::NavigationType;
use crate::page::page::CppPage;

unsafe extern "C" {
    /// Returns an HTML::LocalNavigable, or null.
    fn web_html_local_navigable_with_id(id: &CrossProcessId) -> *mut c_void;
    /// `outcome` is an HTML::HistoryOperationOutcome, which the function takes.
    fn web_html_history_operation_complete(on_complete: *mut c_void, outcome: *mut c_void);
    /// `source_snapshot_params` is an HTML::SourceSnapshotParams, or null.
    fn web_html_changing_navigable_history_step_job_complete(
        on_complete: *mut c_void,
        disposition: Option<&ChangingNavigableHistoryStepJobDisposition>,
        update_only: bool,
        source_snapshot_params: *mut c_void,
    );
    fn web_html_changing_navigable_continuation_applied_without_activation(on_complete: *mut c_void);
    /// Returns an HTML::SourceSnapshotParams. The document may be null.
    fn web_html_create_source_snapshot_params(source_document: *mut c_void) -> *mut c_void;
    /// Returns a GC::Function<void()>.
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_html_create_changing_navigable_continuation_applied_steps(
        on_complete: *mut c_void,
        activated_navigable: *mut c_void,
        previous_entry: *const SessionHistoryEntry,
    ) -> *mut c_void;
    fn web_html_run_function(function: NonNull<c_void>);
    /// Takes the HTML::SessionHistoryEntryDescriptor. The caller takes the reference to the entry.
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_html_local_navigable_resolve_target_entry(
        navigable: *mut c_void,
        local_target_entry: *const SessionHistoryEntry,
        target_entry_descriptor: *mut c_void,
    ) -> *const SessionHistoryEntry;
    /// Takes the vector of HTML::SessionHistoryEntryDescriptor.
    #[expect(improper_ctypes, reason = "C++ reads the entries through its own declaration")]
    fn web_html_local_navigable_session_history_entries_for_navigation_api(
        navigable: *mut c_void,
        entry_descriptors: *mut c_void,
        target_entry: *const SessionHistoryEntry,
        entries: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, *const SessionHistoryEntry),
    );
    /// `updates` is a GC::Function<void(HTML::SessionHistoryEntry&)>.
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_html_apply_history_entry_updates(updates: *mut c_void, entry: *const SessionHistoryEntry);
    fn web_html_local_navigable_can_reuse_window_for_population(
        navigable: *mut c_void,
        population: *const c_void,
    ) -> bool;
    /// Takes the HTML::NavigationPopulation, and answers whether it succeeded. `pending_document` is an
    /// HTML::PendingDocument, or null.
    fn web_html_local_navigable_prepare_navigation_population(
        navigable: *mut c_void,
        population: *mut c_void,
        pending_document: &mut *mut c_void,
    ) -> bool;
    /// Returns an HTML::RemoteNavigable, or null.
    fn web_html_local_navigable_provisional_for(navigable: *mut c_void) -> *mut c_void;
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_html_local_navigable_activate_history_entry(
        navigable: *mut c_void,
        entry: *const SessionHistoryEntry,
        document: *mut c_void,
    );
    fn web_html_local_navigable_notify_navigation_observers_navigation_complete(navigable: *mut c_void);
    fn web_html_pending_document_id(pending_document: *mut c_void, id: &mut CrossProcessId);
    fn web_html_pending_document_takes_over_window_of(pending_document: *mut c_void, document: *mut c_void) -> bool;
    /// Returns a DOM::Document, or null.
    fn web_html_pending_document_document(pending_document: *mut c_void) -> *mut c_void;
    /// Returns a DOM::Document.
    fn web_html_pending_document_take_document_for_activation(pending_document: *mut c_void) -> *mut c_void;
    fn web_html_pending_document_discard(pending_document: *mut c_void);
}

/// Laid out as HTML::ChangingNavigableHistoryStepJobDisposition.
#[repr(u8)]
#[derive(Clone, Copy)]
enum ChangingNavigableHistoryStepJobDisposition {
    Ready,
    Skipped,
}

/// The values of HTML::HistoryStepPopulation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HistoryStepPopulation {
    None,
    UseProvidedSource,
    SnapshotActiveDocument,
}

/// The ID of a history operation or of a navigable, which keys the operations and their jobs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct IdKey(CrossProcessId);

// SAFETY: An ID holds no cells.
unsafe impl Trace for IdKey {
    fn trace(&self, _: &mut Visitor) {}

    fn edge_stores() -> EdgeStores {
        // SAFETY: The value holds no cells.
        unsafe { EdgeStores::assume_no_edges() }
    }
}

/// An HTML::PendingDocument.
#[derive(Clone, Trace)]
struct CppPendingDocument(CppCell);

impl CppPendingDocument {
    /// # Safety
    ///
    /// `pending_document` must be a live PendingDocument, or null.
    unsafe fn from_nullable(pending_document: *mut c_void) -> Option<Self> {
        // SAFETY: Guaranteed by the caller.
        (!pending_document.is_null()).then(|| Self(unsafe { CppCell::from_raw(pending_document) }))
    }

    fn id(&self) -> CrossProcessId {
        let mut id = CrossProcessId::default();
        // SAFETY: The pending document is live.
        unsafe { web_html_pending_document_id(self.0.as_ptr(), &mut id) };
        id
    }

    fn takes_over_window_of(&self, document: &CppDocument) -> bool {
        // SAFETY: The pending document and the document are live.
        unsafe { web_html_pending_document_takes_over_window_of(self.0.as_ptr(), document.as_ptr()) }
    }

    fn document(&self) -> Option<CppDocument> {
        // SAFETY: The pending document is live, and keeps its document alive.
        unsafe {
            let document = web_html_pending_document_document(self.0.as_ptr());
            (!document.is_null()).then(|| CppDocument::from_raw(document))
        }
    }

    fn take_document_for_activation(&self) -> CppDocument {
        // SAFETY: The pending document is live, and LibWeb returns a live document.
        unsafe { CppDocument::from_raw(web_html_pending_document_take_document_for_activation(self.0.as_ptr())) }
    }

    fn discard(&self) {
        // SAFETY: The pending document is live.
        unsafe { web_html_pending_document_discard(self.0.as_ptr()) };
    }
}

/// The state a changing navigable's history step job retains for its continuation.
#[derive(Trace)]
struct ChangingNavigableContinuationState {
    displayed_document: CppDocument,
    #[gc(untraced)]
    target_entry: Rc<SessionHistoryEntry>,
    navigable: CppNavigable,
    update_only: Cell<bool>,
    #[gc(untraced)]
    navigation_type: Option<NavigationType>,

    pending_document: Option<CppPendingDocument>,
    // Whether the embedder holds the parser start of targetEntry's document, if it is new, until it releases it.
    hold_parser_start: Cell<bool>,
    target_document: GcRefCell<Option<CppDocument>>,
    // The document prepared by population and its remaining loading steps.
    pending_target_document: GcRefCell<Option<CppPendingDocument>>,
    #[gc(untraced)]
    unload_of_replaced_document: RefCell<Option<dom_bindings::UnloadOfReplacedDocument>>,
    #[gc(untraced)]
    user_involvement: UserNavigationInvolvement,
}

type ContinuationRef = Gc<EmbedderCell<ChangingNavigableContinuationState>>;

static CHANGING_NAVIGABLE_CONTINUATION_STATE_CLASS: EmbedderClass<ChangingNavigableContinuationState> =
    EmbedderClass::new("ChangingNavigableContinuationState");

impl EmbedderValue for ChangingNavigableContinuationState {
    const CLASS: &'static EmbedderClass<Self> = &CHANGING_NAVIGABLE_CONTINUATION_STATE_CLASS;
}

impl ChangingNavigableContinuationState {
    fn target_document(&self) -> Option<CppDocument> {
        self.target_document.borrow().clone()
    }

    fn pending_target_document(&self) -> Option<CppPendingDocument> {
        self.pending_target_document.borrow().clone()
    }

    fn discard_pending_document(&self) {
        if let Some(pending_document) = self.pending_target_document() {
            pending_document.discard();
        }
    }
}

thread_local! {
    // The dequeued continuations that hold the parser start of the document that they activate, by navigable, until
    // they activate it.
    static CONTINUATIONS_HOLDING_PARSER_START:
        RefCell<HashMap<IdKey, GcWeak<EmbedderCell<ChangingNavigableContinuationState>>>> = RefCell::default();
}

pub(crate) fn forget_continuations_holding_parser_start_of_agent() {
    CONTINUATIONS_HOLDING_PARSER_START.with_borrow_mut(HashMap::clear);
}

fn cancel_held_parser_start(vm: &Vm, navigable_id: CrossProcessId, document_id: CrossProcessId) {
    let cx = on_main_thread(vm);
    CONTINUATIONS_HOLDING_PARSER_START.with_borrow_mut(|continuations| {
        let Some(continuation) = continuations.get(&IdKey(navigable_id)).and_then(GcWeak::get) else {
            return;
        };
        let document_matches = continuation
            .target_document()
            .is_some_and(|document| dom_bindings::document_cross_process_id(cx, document.cell()) == document_id)
            || continuation
                .pending_target_document()
                .is_some_and(|document| document.id() == document_id);
        if !document_matches {
            return;
        }
        continuation.hold_parser_start.set(false);
        continuations.remove(&IdKey(navigable_id));
    });
}

#[derive(Default, Trace)]
struct ChangingNavigableJob {
    continuation: Option<ContinuationRef>,
    awaiting_population: Option<ContinuationRef>,
}

#[derive(Default, Trace)]
struct HistoryOperationState {
    pending_document: Option<CppPendingDocument>,
    #[gc(untraced)]
    local_target_navigable_id: Option<CrossProcessId>,
    #[gc(untraced)]
    local_target_entry: Option<Rc<SessionHistoryEntry>>,
    /// A GC::Function<void(HTML::HistoryOperationOutcome)>.
    on_complete: Option<CppCell>,
    changing_navigable_jobs: HashMap<IdKey, ChangingNavigableJob>,
}

/// The renderer's share of session history operations for the documents a Page hosts. The Hub process owns the session
/// history traversal queue and the canonical session history; this object keeps the records for operations requested
/// from this page and the state those operations retain between the jobs the Hub process dispatches here.
#[derive(Trace)]
pub(crate) struct HistoryExecutor {
    page: CppPage,

    // One record per history operation this process participates in, keyed by the operation id generated by the
    // operation's initiator. Records for operations requested here exist from the request until
    // complete_history_operation; records for operations initiated elsewhere are created by the first job that
    // references them.
    history_operations: GcRefCell<HashMap<IdKey, HistoryOperationState>>,
}

type HistoryExecutorRef = Gc<EmbedderCell<HistoryExecutor>>;

static HISTORY_EXECUTOR_CLASS: EmbedderClass<HistoryExecutor> = EmbedderClass::new("HistoryExecutor");

impl EmbedderValue for HistoryExecutor {
    const CLASS: &'static EmbedderClass<Self> = &HISTORY_EXECUTOR_CLASS;
}

fn document_state_of(entry: &SessionHistoryEntry) -> Rc<DocumentState> {
    entry
        .document_state()
        .expect("the session history entry has a document state")
}

fn local_navigable_with_id(id: CrossProcessId) -> Option<CppNavigable> {
    // SAFETY: LibWeb returns a live navigable, or null.
    unsafe {
        let navigable = web_html_local_navigable_with_id(&id);
        (!navigable.is_null()).then(|| CppNavigable::from_raw(navigable))
    }
}

fn complete_job(
    on_complete: &CppCell,
    disposition: Option<ChangingNavigableHistoryStepJobDisposition>,
    update_only: bool,
    source_snapshot_params: Option<&CppCell>,
) {
    // SAFETY: The cells are live.
    unsafe {
        web_html_changing_navigable_history_step_job_complete(
            on_complete.as_ptr(),
            disposition.as_ref(),
            update_only,
            source_snapshot_params.map_or(core::ptr::null_mut(), CppCell::as_ptr),
        );
    }
}

fn complete_continuation_without_activation(on_complete: &CppCell) {
    // SAFETY: The function is live.
    unsafe { web_html_changing_navigable_continuation_applied_without_activation(on_complete.as_ptr()) };
}

/// Captures the state of activatedNavigable and previousEntry as of this call, as updateDocument can run script.
fn continuation_applied_steps(
    on_complete: &CppCell,
    activated_navigable: &CppNavigable,
    previous_entry: Option<&Rc<SessionHistoryEntry>>,
) -> CppCell {
    // SAFETY: The cells and the entry are live, and LibWeb returns a live function.
    unsafe {
        CppCell::from_raw(web_html_create_changing_navigable_continuation_applied_steps(
            on_complete.as_ptr(),
            activated_navigable.as_ptr(),
            previous_entry.map_or(core::ptr::null(), Rc::as_ptr),
        ))
    }
}

fn run_function(function: &CppCell) {
    // SAFETY: The function is live.
    unsafe { web_html_run_function(function.non_null()) };
}

fn is_same_document_push_or_replace(
    vm: &Vm,
    navigation_type: Option<NavigationType>,
    target_entry: &SessionHistoryEntry,
    displayed_document: &CppDocument,
) -> bool {
    if !matches!(navigation_type, Some(NavigationType::Push | NavigationType::Replace)) {
        return false;
    }

    document_state_of(target_entry).document_id() == Some(unique_id_of(on_main_thread(vm), displayed_document.cell()))
}

fn queue_apply_history_step_task<C: Trace + Clone + 'static>(
    vm: &Vm,
    navigable: &CppNavigable,
    captures: C,
    steps: fn(&Vm, C),
    discard_steps: Option<fn(&Vm, C)>,
) {
    // AD-HOC: Queue the task with navigable's active Document instead of using queue_a_global_task(active_window). During
    //         initial about:blank Window reuse, active_window()'s associated Document can already be the pending
    //         Document, but the apply-history task must run against the current active Document.
    // NB: The task does not run while the Document is not fully active, as once its navigable is destroyed, which leaves
    //     its job without a reply. The Hub process ends the jobs of a navigable it removes, and of a document another
    //     operation replaces.
    let active_document = navigable.active_document();
    queue_a_task_with_document(
        vm,
        TaskSource::NavigationAndTraversal,
        active_document.as_ref().map(CppDocument::as_cell),
        captures,
        steps,
        discard_steps,
    );
}

/// In both cases of step 12.8 of apply the history step, afterDocumentPopulated, for a changing navigable continuation.
#[derive(Clone, Trace)]
struct AfterDocumentPopulated {
    executor: HistoryExecutorRef,
    #[gc(untraced)]
    operation_id: CrossProcessId,
    changing_navigable_continuation: ContinuationRef,
    /// An HTML::OnChangingNavigableHistoryStepJobComplete.
    on_complete: CppCell,
}

impl AfterDocumentPopulated {
    fn run(self, vm: &Vm, document: Option<CppPendingDocument>) {
        let changing_navigable_continuation = self.changing_navigable_continuation;

        // NB: Population that produces no document leaves targetEntry's document as it was.
        if document.is_some() {
            changing_navigable_continuation
                .pending_target_document
                .replace(document);
        }

        // 1. If targetEntry's document is null, then set changingNavigableContinuation's update-only to true.
        if changing_navigable_continuation.target_document().is_none()
            && changing_navigable_continuation.pending_target_document().is_none()
        {
            changing_navigable_continuation.update_only.set(true);
        }

        // NB: The Hub process runs steps 2 and 3.

        // 4. Enqueue changingNavigableContinuation on changingNavigableContinuations.
        self.executor.enqueue_changing_navigable_continuation(
            vm,
            self.operation_id,
            changing_navigable_continuation,
            &self.on_complete,
        );
    }
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
///
/// # Safety
///
/// `population` must be a live HTML::NavigationPopulation, which this takes.
// NB: The steps from step 5 on, for the navigation params the Hub process obtained, with completionSteps queuing
//     afterDocumentPopulated.
unsafe fn run_population_steps(
    vm: &Vm,
    navigable: &CppNavigable,
    population: *mut c_void,
    after_document_populated: AfterDocumentPopulated,
) {
    // SAFETY: The navigable is live, and the caller passes a live population.
    if navigable.as_navigable_ref().has_been_destroyed()
        || navigable.active_window().is_none()
        || !unsafe { web_html_local_navigable_can_reuse_window_for_population(navigable.as_ptr(), population) }
    {
        after_document_populated.run(vm, None);
        return;
    }
    let mut document = core::ptr::null_mut();
    // SAFETY: As above.
    if !unsafe { web_html_local_navigable_prepare_navigation_population(navigable.as_ptr(), population, &mut document) }
    {
        after_document_populated.run(vm, None);
        return;
    }
    // SAFETY: LibWeb returns a live pending document, or null.
    let document = unsafe { CppPendingDocument::from_nullable(document) };
    queue_apply_history_step_task(
        vm,
        navigable,
        (after_document_populated, document),
        |vm, (after_document_populated, document)| after_document_populated.run(vm, document),
        Some(|_, (_, document)| {
            if let Some(document) = document {
                document.discard();
            }
        }),
    );
}

/// Steps 8.1 and 8.2 of apply the history step, and the ongoing navigation step 8.4 gives navigable, as the Hub process
/// ran them for a navigable this process hosts.
///
/// # Safety
///
/// `target_entry_descriptor` must be a live HTML::SessionHistoryEntryDescriptor, which this takes.
unsafe fn claim_ui_target_entry(
    vm: &Vm,
    navigable: &CppNavigable,
    local_target_entry: Option<Rc<SessionHistoryEntry>>,
    target_entry_descriptor: *mut c_void,
    navigation_type: Option<NavigationType>,
    finalized_navigation_id: Option<&Utf16String>,
    ongoing_navigation_is_traversal: bool,
) -> Rc<SessionHistoryEntry> {
    let local_navigable = navigable.as_local_navigable_ref();

    // 8.1. Let targetEntry be the result of getting the target history entry given navigable and targetStep.
    // NB: The Hub process already ran that step against canonical history and sent the selected entry with this job.
    //     Retain that exact local entry instead of repeating the global-step lookup in WebContent.
    // SAFETY: The navigable and the entry are live, and LibWeb gives up a reference to the entry it returns.
    let claimed_target_entry = unsafe {
        Rc::from_raw(web_html_local_navigable_resolve_target_entry(
            navigable.as_ptr(),
            local_target_entry.as_ref().map_or(core::ptr::null(), Rc::as_ptr),
            target_entry_descriptor,
        ))
    };

    // 8.2. Set navigable's current session history entry to targetEntry.
    local_navigable.set_current_session_history_entry(claimed_target_entry.clone());

    // NB: The Hub process ran step 8.4 of apply the history step, "Set navigable's ongoing navigation to 'traversal'".
    //     Mirror its result here.
    // AD-HOC: A push or replace leaves a newer navigation's ID in place, as that navigation goes on and commits after
    //         this one, and nulls the ID of the navigation it finalizes. See https://github.com/whatwg/html/issues/12581.
    if ongoing_navigation_is_traversal {
        local_navigable
            .set_the_ongoing_navigation_without_informing_the_navigation_api(Some(OngoingNavigation::Traversal));

        // AD-HOC: Only step 12 of navigate stops an iframe's lazy loading, but the update for a navigable's creation
        //         also traverses a child that a repopulated document created, to the entry its restored nested history
        //         holds. That entry's document takes the place of the one the iframe's src would load, so the iframe
        //         stops lazy loading here too, or its lazy load resumption steps would navigate the restored document
        //         away once the iframe is scrolled into view.
        if navigation_type.is_none()
            && let Some(container) = navigable.container()
            && let Some(iframe) = container.downcast::<node_classes::HTMLIFrameElement>()
        {
            dom_bindings::stop_lazy_loading(on_main_thread(vm), iframe.cell());
        }
    } else if finalized_navigation_id
        .is_some_and(|finalized_navigation_id| local_navigable.is_ongoing_navigation(finalized_navigation_id))
    {
        local_navigable.set_the_ongoing_navigation_without_informing_the_navigation_api(None);
    }

    claimed_target_entry
}

/// The job of apply the history step for a changing navigable, laid out as the struct of the same name in
/// HTML/HistoryExecutor.cpp.
#[repr(C)]
struct FfiChangingNavigableHistoryJob<'a> {
    navigable_id: CrossProcessId,
    /// An HTML::SessionHistoryEntryDescriptor, which the job takes.
    target_entry_descriptor: *mut c_void,
    navigation_type: Option<&'a u8>,
    /// The raw word of a string.
    finalized_navigation_id: Option<&'a usize>,
    /// An HTML::OnChangingNavigableHistoryStepJobComplete.
    on_complete: NonNull<c_void>,
    user_involvement: UserNavigationInvolvement,
    ongoing_navigation_is_traversal: bool,
}

#[derive(Clone, Trace)]
struct ChangingNavigableHistoryJobTask {
    executor: HistoryExecutorRef,
    #[gc(untraced)]
    operation_id: CrossProcessId,
    #[gc(untraced)]
    navigation_type: Option<NavigationType>,
    #[gc(untraced)]
    user_involvement: UserNavigationInvolvement,
    #[gc(untraced)]
    population: HistoryStepPopulation,
    pending_document: Option<CppPendingDocument>,
    #[gc(untraced)]
    claimed_target_entry: Rc<SessionHistoryEntry>,
    navigable: CppNavigable,
    on_complete: CppCell,
}

impl ChangingNavigableHistoryJobTask {
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step
    // NB: The steps that step 12 queues.
    fn run(self, vm: &Vm) {
        let cx = on_main_thread(vm);
        let Self {
            executor,
            operation_id,
            navigation_type,
            user_involvement,
            population,
            pending_document,
            claimed_target_entry,
            navigable,
            on_complete,
        } = self;

        // 1. Let displayedEntry be navigable's active session history entry.
        let displayed_entry = navigable.active_session_history_entry();
        let is_displayed_entry = |entry: &Rc<SessionHistoryEntry>| {
            displayed_entry
                .as_ref()
                .is_some_and(|displayed_entry| Rc::ptr_eq(displayed_entry, entry))
        };

        // 2. Let targetEntry be navigable's current session history entry.
        // AD-HOC: The entry this job claimed, rather. A synchronous navigation that jumps the queue during this run's
        //         apply-history-step re-claims the navigable before this task runs, and the run still applies its
        //         claimed target entry once the jumped navigation's nested run completes.
        let target_entry = claimed_target_entry;
        let target_entry_document_state = document_state_of(&target_entry);

        // 3. Let changingNavigableContinuation be a changing navigable continuation state with:
        // NB: targetEntry's document, as this process has it: the document the finalized navigation populated, or the
        //     active document if targetEntry's document state has it. Any other is null until population.
        let active_document = navigable
            .active_document()
            .expect("the navigable has an active document");
        let target_document = (pending_document.is_none()
            && target_entry_document_state.document_id() == Some(unique_id_of(cx, active_document.cell())))
        .then(|| active_document.clone());
        let changing_navigable_continuation =
            CHANGING_NAVIGABLE_CONTINUATION_STATE_CLASS.allocate(vm, |_| ChangingNavigableContinuationState {
                displayed_document: active_document.clone(),
                target_entry: target_entry.clone(),
                navigable: navigable.clone(),
                update_only: Cell::new(false),
                navigation_type,
                pending_document: pending_document.clone(),
                hold_parser_start: Cell::new(false),
                target_document: GcRefCell::new(target_document),
                pending_target_document: GcRefCell::new(pending_document),
                unload_of_replaced_document: RefCell::new(None),
                user_involvement,
            });

        // 4. If displayedEntry is targetEntry and targetEntry's document state's reload pending is false:
        // AD-HOC: A same-document push or replace is update-only too. Its document displays its entry already, or a
        //         newer one a synchronous navigation that jumped the queue pushed or replaced, which the continuation
        //         then leaves displayed.
        if (is_displayed_entry(&target_entry) && !target_entry_document_state.reload_pending())
            || is_same_document_push_or_replace(vm, navigation_type, &target_entry, &active_document)
        {
            // 1. Set changingNavigableContinuation's update-only to true.
            changing_navigable_continuation.update_only.set(true);

            // 2. Enqueue changingNavigableContinuation on changingNavigableContinuations.
            executor.enqueue_changing_navigable_continuation(
                vm,
                operation_id,
                changing_navigable_continuation,
                &on_complete,
            );

            // 3. Abort these steps.
            return;
        }

        // 5. Switch on navigationType:
        match navigation_type {
            // - "reload": Assert: targetEntry's document state's reload pending is true.
            // AD-HOC: A reload applies the current step to every navigable, so one whose document does not show its entry
            //         for that step yet, as when a traversal before the reload has not finished, changes too, without
            //         reload pending.
            Some(NavigationType::Reload) => {}
            // - "traverse": Assert: targetEntry's document state's ever populated is true.
            // AD-HOC: document.open() on an initial about:blank clears its is initial about:blank without populating its
            //         entry, so the next navigation pushes a new entry rather than replacing it, and traversing back
            //         reaches an entry that was never populated.
            Some(NavigationType::Traverse) => {}
            // FIXME: Add ever populated check
            // - "replace": Assert: targetEntry's step is displayedEntry's step and targetEntry's document state's ever populated is false.
            Some(NavigationType::Replace) => {}
            // FIXME: Add ever populated check, and fix the bug where top level traversable's step is not updated when a child navigable navigates
            // - "push": Assert: targetEntry's step is displayedEntry's step + 1 and targetEntry's document state's ever populated is false.
            // NB: A pushState() that jumps the traversal queue while this job is paused takes targetEntry's step:
            //     It clears targetEntry away as forward history, and appends its own entry at that step. So, the
            //     two steps can be equal here, and that's no reason to drop the push. The Hub process appends
            //     targetEntry again, after the pushed entry, when it processes this job's continuation
            //     (ApplyHistoryStep::process_changing_navigable_continuations). Gecko/WebKit/Blink keep such a load
            //     as well, and add its entry after the pushed one when it commits: A pushState() leaves the pending
            //     load alone in Gecko nsDocShell::UpdateURLAndHistory, WebKit FrameLoader::updateURLAndHistory, and
            //     Blink RenderFrameHostImpl::DidCommitSameDocumentNavigation.
            Some(NavigationType::Push) => assert!(!is_displayed_entry(&target_entry)),
            None => {}
        }

        // 6. Let oldOrigin be targetEntry's document state's origin.
        let old_origin = target_entry_document_state.origin();

        // 7. If all of the following are true:
        //   * navigationType is "traverse";
        //   * navigable is not traversable;
        //   * targetEntry is not displayedEntry; and
        //   * oldOrigin is the same as displayedEntry's document state's origin,
        // then:
        if navigation_type == Some(NavigationType::Traverse)
            && !navigable.is_top_level_traversable()
            && !is_displayed_entry(&target_entry)
            && match (
                &old_origin,
                &displayed_entry
                    .as_deref()
                    .and_then(|entry| document_state_of(entry).origin()),
            ) {
                (Some(old_origin), Some(displayed_origin)) => old_origin.is_same_origin(displayed_origin),
                (old_origin, displayed_origin) => old_origin.is_none() && displayed_origin.is_none(),
            }
        {
            // 1. Let navigation be navigable's active window's navigation API.
            let active_window = navigable.active_window().expect("the navigable has an active window");
            let navigation = active_window.state().navigation(vm);

            // 2. Fire a traverse navigate event at navigation given targetEntry and userInvolvement.
            navigation.fire_a_traverse_navigate_event(vm, target_entry, user_involvement, None);
        }

        // 8. If targetEntry's document is null, or targetEntry's document state's reload pending is true:
        // NB: The Hub process decides this, and runs the substeps but for step 4's snapshot of navigable's active document.
        if population != HistoryStepPopulation::None {
            {
                let mut history_operations = executor.history_operations.borrow_mut(vm);
                let Some(operation) = history_operations.get_mut(&IdKey(operation_id)) else {
                    return;
                };
                operation
                    .changing_navigable_jobs
                    .entry(IdKey(navigable.id()))
                    .or_default()
                    .awaiting_population = Some(changing_navigable_continuation);
            }

            // 4. If potentiallyTargetSpecificSourceSnapshotParams is null, then set it to the result of snapshotting source snapshot params given navigable's active document.
            let active_document_source_snapshot_params = (population == HistoryStepPopulation::SnapshotActiveDocument)
                .then(|| {
                    let active_document = navigable.active_document();
                    let active_document = active_document
                        .as_ref()
                        .map_or(core::ptr::null_mut(), CppDocument::as_ptr);
                    // SAFETY: The document is live, or null, and LibWeb returns live source snapshot params.
                    unsafe { CppCell::from_raw(web_html_create_source_snapshot_params(active_document)) }
                });

            // 5. Set targetEntry's document state's reload pending to false.
            // NB: This process's copy of targetEntry, which the Hub process clears in its session history.
            target_entry_document_state.set_reload_pending(false);
            target_entry_document_state.set_reload_bypasses_cache(false);

            complete_job(
                &on_complete,
                None,
                false,
                active_document_source_snapshot_params.as_ref(),
            );
        }
        // Otherwise, run afterDocumentPopulated immediately.
        else {
            AfterDocumentPopulated {
                executor,
                operation_id,
                changing_navigable_continuation,
                on_complete,
            }
            .run(vm, None);
        }
    }
}

/// How to apply the changing navigable continuation the Hub process dequeued, laid out as the struct of the same name in
/// HTML/HistoryExecutor.cpp.
#[repr(C)]
struct FfiChangingNavigableContinuationApplication {
    navigable_id: CrossProcessId,
    target_entry_document_state_id: CrossProcessId,
    /// The raw word of a string.
    target_entry_navigation_api_id: usize,
    script_history_length: u64,
    script_history_index: u64,
    /// A vector of HTML::SessionHistoryEntryDescriptor, which the continuation takes.
    entry_descriptors_for_navigation_api: *mut c_void,
    /// A GC::Function<void(HTML::SessionHistoryEntry&)>.
    history_entry_updates: NonNull<c_void>,
    /// An HTML::OnChangingNavigableContinuationApplied.
    on_complete: NonNull<c_void>,
    hold_parser_start: bool,
}

/// The afterPotentialUnloads that step 14.13 of apply the history step defines.
#[derive(Clone, Trace)]
struct AfterPotentialUnloads {
    continuation: ContinuationRef,
    #[gc(untraced)]
    target_entry: Rc<SessionHistoryEntry>,
    #[gc(untraced)]
    script_history_length: u64,
    #[gc(untraced)]
    script_history_index: u64,
    #[gc(untraced)]
    entries_for_navigation_api: Rc<Vec<Rc<SessionHistoryEntry>>>,
    history_entry_updates: CppCell,
    on_complete: CppCell,
}

impl AfterPotentialUnloads {
    // 13. In both cases, let afterPotentialUnloads be the following steps:
    fn run(self, vm: &Vm) {
        let cx = on_main_thread(vm);
        let Self {
            continuation,
            target_entry,
            script_history_length,
            script_history_index,
            entries_for_navigation_api,
            history_entry_updates,
            on_complete,
        } = self;
        let navigable = &continuation.navigable;
        let local_navigable = navigable.as_local_navigable_ref();
        let displayed_document = &continuation.displayed_document;
        let update_only = continuation.update_only.get();

        CONTINUATIONS_HOLDING_PARSER_START.with_borrow_mut(|continuations| {
            let navigable_id = IdKey(navigable.id());
            if continuations
                .get(&navigable_id)
                .and_then(GcWeak::get)
                .is_some_and(|held| held.as_non_null() == continuation.as_non_null())
            {
                continuations.remove(&navigable_id);
            }
        });

        // AD-HOC: A provisional navigable stands in for a navigable another process hosts, which is destroyed as soon
        //         as its container is removed, e.g. while displayedDocument unloads. The provisional navigable is only
        //         discarded once that navigable's subtree has unloaded, and has no container to take over until then.
        // SAFETY: The navigable is live, and LibWeb returns a live navigable, or null.
        let provisional_for = unsafe {
            let provisional_for = web_html_local_navigable_provisional_for(navigable.as_ptr());
            (!provisional_for.is_null()).then(|| CppNavigable::from_raw(provisional_for))
        };
        if provisional_for.is_some_and(|provisional_for| provisional_for.is_in_a_destroyed_subtree()) {
            continuation.discard_pending_document();
            complete_continuation_without_activation(&on_complete);
            return;
        }

        // AD-HOC: This process can destroy the navigable, or an ancestor of it, while displayedDocument unloads.
        if navigable.is_in_a_destroyed_subtree() {
            continuation.discard_pending_document();
            complete_continuation_without_activation(&on_complete);
            return;
        }

        // NB: Only step 14.11 applies a same-document push or replace: its targetEntry's document is displayedDocument.
        if is_same_document_push_or_replace(vm, continuation.navigation_type, &target_entry, displayed_document)
            && navigable
                .active_session_history_entry()
                .is_none_or(|active_entry| !Rc::ptr_eq(&active_entry, &target_entry))
        {
            continuation.discard_pending_document();
            complete_continuation_without_activation(&on_complete);
            return;
        }

        // AD-HOC: What populating targetEntry's document changed in it, and steps 2 and 3 of afterDocumentPopulated, which
        //         the Hub process ran, are applied after potential unloads: For a reload, targetEntry is displayedDocument's
        //         entry. See https://github.com/whatwg/html/issues/9869.
        if !update_only {
            // SAFETY: The function and the entry are live.
            unsafe { web_html_apply_history_entry_updates(history_entry_updates.as_ptr(), Rc::as_ptr(&target_entry)) };
        }

        // A reused initial Window stays associated with displayedDocument until unload finishes.
        if !update_only && let Some(pending_target_document) = continuation.pending_target_document() {
            let target_document = pending_target_document.take_document_for_activation();
            if let Some(unload) = &*continuation.unload_of_replaced_document.borrow() {
                dom_bindings::take_unload_timing_of_replaced_document(cx, target_document.cell(), unload);
            }
            continuation.target_document.replace(Some(target_document));
        }

        // 1. Let previousEntry be navigable's active session history entry.
        let previous_entry = navigable.active_session_history_entry();

        // NB: previousEntry's document is unloaded before updateDocument runs, so the fact navigation.activation needs
        //     from it is captured from the document that was displayed when this step began. A provisional navigable's
        //     entry is its stand-in's, which, like an initial about:blank's, gives navigation.activation no old entry.
        let previous_entry_document_is_initial_about_blank =
            dom_bindings::document_is_initial_about_blank(cx, displayed_document.cell())
                || local_navigable.is_provisional();

        // AD-HOC: targetEntry's document is null when population produced no document, which made the continuation
        //         update-only. The spec then updates that null document. Update displayedDocument instead.
        let resolved_document = continuation
            .target_document()
            .unwrap_or_else(|| displayed_document.clone());

        // 2. If changingNavigableContinuation's update-only is false, then activate history entry targetEntry for navigable.
        if !update_only {
            // SAFETY: The navigable, the entry and the document are live.
            unsafe {
                web_html_local_navigable_activate_history_entry(
                    navigable.as_ptr(),
                    Rc::as_ptr(&target_entry),
                    resolved_document.as_ptr(),
                );
            }

            // https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation
            // 2. Set navigable's is delaying load events to false.
            // AD-HOC: Not until the navigation's document is active. Before, the container document sees the displayed
            //         document instead, and an initial about:blank is ready for post-load tasks, so nothing would delay
            //         the container's load event.
            if continuation.pending_document.is_some() {
                local_navigable.set_delaying_load_events(false);
            }
        }
        let continuation_applied_steps =
            (!update_only).then(|| continuation_applied_steps(&on_complete, navigable, previous_entry.as_ref()));

        // 3. Let updateDocument be an algorithm step which performs update document for history step application given
        //    targetEntry's document, targetEntry, changingNavigableContinuation's update-only, scriptHistoryLength,
        //    scriptHistoryIndex, navigationType, entriesForNavigationAPI, previousEntry, and stickyActivationToCarryOver.
        // FIXME: Pass stickyActivationToCarryOver.
        let update_document = UpdateDocument {
            continuation,
            resolved_document: resolved_document.clone(),
            target_entry: target_entry.clone(),
            script_history_length,
            script_history_index,
            entries_for_navigation_api,
            previous_entry,
            previous_entry_document_is_initial_about_blank,
        };

        let target_entry_document_is_displayed_document =
            document_state_of(&target_entry).document_id() == Some(unique_id_of(cx, displayed_document.cell()));
        let target_entry_document_is_new = dom_bindings::document_latest_entry(cx, resolved_document.cell()).is_none();

        // 4. If targetEntry's document is equal to displayedDocument, then perform updateDocument.
        if target_entry_document_is_displayed_document {
            update_document.clone().perform(vm);
        }
        // 5. Otherwise, queue a global task on the navigation and traversal task source given targetEntry's document's relevant global object to perform updateDocument.
        // AD-HOC: For a new document, perform updateDocument in this task instead, below. The document is active from
        //         here on, so script in another document, such as its parent's, can reach its navigation API, which has
        //         entries and events enabled and has to have its entries by then. Its own scripts still wait for a task:
        //         The parser starts in one.
        //         Spec issue: https://github.com/whatwg/html/issues/13424
        else if !target_entry_document_is_new {
            queue_a_global_task(
                vm,
                resolved_document.relevant_settings_object().realm().global_object(),
                TaskSource::NavigationAndTraversal,
                update_document.clone(),
                |vm, update_document| update_document.perform(vm),
            );
        }

        // 6. Increment completedChangeJobs.
        match &continuation_applied_steps {
            Some(continuation_applied_steps) => run_function(continuation_applied_steps),
            None => complete_continuation_without_activation(&on_complete),
        }

        // NB: This follows step 6, which tells the Hub process that this process hosts the navigable, so the Hub process
        //     accepts the events updateDocument reports for it.
        if !target_entry_document_is_displayed_document && target_entry_document_is_new {
            if continuation.hold_parser_start.get() {
                dom_bindings::hold_document_parser_start(cx, resolved_document.cell());
            }
            update_document.perform(vm);
        }
    }
}

#[derive(Clone, Trace)]
struct UpdateDocument {
    continuation: ContinuationRef,
    resolved_document: CppDocument,
    #[gc(untraced)]
    target_entry: Rc<SessionHistoryEntry>,
    #[gc(untraced)]
    script_history_length: u64,
    #[gc(untraced)]
    script_history_index: u64,
    #[gc(untraced)]
    entries_for_navigation_api: Rc<Vec<Rc<SessionHistoryEntry>>>,
    #[gc(untraced)]
    previous_entry: Option<Rc<SessionHistoryEntry>>,
    previous_entry_document_is_initial_about_blank: bool,
}

impl UpdateDocument {
    fn perform(self, vm: &Vm) {
        let update_only = self.continuation.update_only.get();

        // NB: The specification initializes the navigation API entries for every newly activated document.
        //     Gating this on a non-null navigationType left documents activated by a creation/destruction
        //     update without an initialized navigation API entry list, which crashes the first same-document
        //     update on them (for example a document.open() on a child that finished loading while the
        //     creation update was still queued).
        update_document_for_history_step_application(
            vm,
            &self.resolved_document,
            self.target_entry.clone(),
            update_only,
            self.script_history_length,
            self.script_history_index,
            self.continuation.navigation_type,
            Some(&self.entries_for_navigation_api),
            self.previous_entry,
            self.previous_entry_document_is_initial_about_blank,
            document_state_of(&self.target_entry).initiator_origin().as_deref(),
            Some(self.continuation.user_involvement),
        );

        if update_only {
            // SAFETY: The navigable is live.
            unsafe {
                web_html_local_navigable_notify_navigation_observers_navigation_complete(
                    self.continuation.navigable.as_ptr(),
                );
            }
        }
    }
}

impl HistoryExecutor {
    fn record_history_operation(&self, vm: &Vm, state: HistoryOperationState) -> CrossProcessId {
        let operation_id = self.page.client().allocate_cross_process_id();
        self.history_operations
            .borrow_mut(vm)
            .insert(IdKey(operation_id), state);
        operation_id
    }

    fn revoke_history_operation(&self, operation_id: CrossProcessId) {
        if self.history_operations.borrow().contains_key(&IdKey(operation_id)) {
            self.page.client().page_did_revoke_history_operation(operation_id);
        }
    }

    /// # Safety
    ///
    /// `outcome` must be a live HTML::HistoryOperationOutcome, which this takes.
    unsafe fn complete_ui_history_operation(
        &self,
        vm: &Vm,
        operation_id: CrossProcessId,
        outcome: *mut c_void,
        target_entry_step: Option<i32>,
    ) {
        // AD-HOC: A canceled or stale operation discards the documents it was to create.
        let populated_documents = MarkedVec::new(vm);
        let (changing_navigable_ids, local_target_navigable_id, local_target_entry, on_complete) = {
            let mut history_operations = self.history_operations.borrow_mut(vm);
            let Some(operation) = history_operations.remove(&IdKey(operation_id)) else {
                return;
            };
            if let Some(pending_document) = operation.pending_document {
                populated_documents.push(pending_document);
            }
            for continuation in operation
                .changing_navigable_jobs
                .values()
                .filter_map(|job| job.continuation)
            {
                if let Some(pending_target_document) = continuation.pending_target_document() {
                    populated_documents.push(pending_target_document);
                }
            }
            (
                operation.changing_navigable_jobs.into_keys().collect::<Vec<_>>(),
                operation.local_target_navigable_id,
                operation.local_target_entry,
                operation.on_complete,
            )
        };

        // AD-HOC: A canceled or stale operation can leave a claimed navigable whose continuation was never applied.
        for IdKey(navigable_id) in changing_navigable_ids {
            if let Some(navigable) = local_navigable_with_id(navigable_id) {
                navigable.as_local_navigable_ref().clear_ongoing_history_traversal();
            }
        }

        for document in (0..).map_while(|index| populated_documents.get(index)) {
            document.discard();
        }

        if let Some(target_entry_step) = target_entry_step
            && let Some(local_target_navigable_id) = local_target_navigable_id
            && let Some(local_target_entry) = local_target_entry
            && local_target_entry.step().is_none()
            && let Some(navigable) = local_navigable_with_id(local_target_navigable_id)
            && !navigable.is_top_level_traversable()
        {
            local_target_entry.set_step(target_entry_step);
        }
        if let Some(on_complete) = on_complete {
            // SAFETY: The function is live, and the caller passes a live outcome.
            unsafe { web_html_history_operation_complete(on_complete.as_ptr(), outcome) };
        }
    }

    fn enqueue_changing_navigable_continuation(
        &self,
        vm: &Vm,
        operation_id: CrossProcessId,
        continuation: ContinuationRef,
        on_complete: &CppCell,
    ) {
        let is_operation_in_progress = match self.history_operations.borrow_mut(vm).get_mut(&IdKey(operation_id)) {
            Some(operation) => {
                operation
                    .changing_navigable_jobs
                    .get_mut(&IdKey(continuation.navigable.id()))
                    .expect("the operation has a job for the navigable")
                    .continuation = Some(continuation);
                true
            }
            None => false,
        };
        if !is_operation_in_progress {
            continuation.discard_pending_document();
        }

        complete_job(
            on_complete,
            Some(ChangingNavigableHistoryStepJobDisposition::Ready),
            continuation.update_only.get(),
            None,
        );
    }

    /// Step 5.2 of deactivate a document for a cross-document navigation: set navigable's ongoing navigation to null.
    // NB: This mirrors it for the navigable whose job this operation's continuation is, and leaves a newer navigation's.
    fn clear_ui_changing_navigable_ongoing_traversal(
        &self,
        operation_id: CrossProcessId,
        navigable_id: CrossProcessId,
    ) {
        let continuation = self
            .history_operations
            .borrow()
            .get(&IdKey(operation_id))
            .and_then(|operation| operation.changing_navigable_jobs.get(&IdKey(navigable_id)))
            .and_then(|job| job.continuation);
        if let Some(continuation) = continuation {
            continuation
                .navigable
                .as_local_navigable_ref()
                .clear_ongoing_history_traversal();
        }
    }

    /// Steps 14.4 to 14.10 and step 14.13 of apply the history step, for the changing navigable continuation the Hub
    /// process dequeued.
    ///
    /// # Safety
    ///
    /// What `application` points at must be live.
    unsafe fn dequeue_ui_changing_navigable_continuation(
        &self,
        vm: &Vm,
        operation_id: CrossProcessId,
        application: &FfiChangingNavigableContinuationApplication,
    ) -> Option<AfterPotentialUnloads> {
        let continuation = {
            let mut history_operations = self.history_operations.borrow_mut(vm);
            let operation = history_operations
                .get_mut(&IdKey(operation_id))
                .expect("the operation is in progress");
            let continuation = operation
                .changing_navigable_jobs
                .remove(&IdKey(application.navigable_id))
                .and_then(|job| job.continuation)
                .expect("the operation has a continuation for the navigable");

            // NB: From here on, the continuation either creates targetEntry's document or discards it. Completing the
            //     operation no longer does.
            if let (Some(pending_document), Some(pending_target_document)) =
                (&operation.pending_document, continuation.pending_target_document())
                && pending_document.0.as_ptr() == pending_target_document.0.as_ptr()
            {
                operation.pending_document = None;
            }
            continuation
        };

        // 4. Let displayedDocument be changingNavigableContinuation's displayed document.
        let displayed_document = &continuation.displayed_document;

        // 5. Let targetEntry be changingNavigableContinuation's target entry.
        let mut target_entry = continuation.target_entry.clone();

        // 6. Let navigable be changingNavigableContinuation's navigable.
        let navigable = &continuation.navigable;

        // AD-HOC: This process can destroy the navigable, an ancestor of it, or the displayed document, before the Hub
        //         process removes it.
        if navigable.is_in_a_destroyed_subtree() || displayed_document.navigable().is_none() {
            continuation.discard_pending_document();
            return None;
        }

        // 7. Let (scriptHistoryLength, scriptHistoryIndex) be the result of getting the history object length and index given traversable and targetStep.
        let script_history_length = application.script_history_length;
        let script_history_index = application.script_history_index;

        // 9. Let entriesForNavigationAPI be the result of getting session history entries for the navigation API given navigable and targetStep.
        // NB: The Hub process got these, and sent their descriptors.
        unsafe extern "C" fn append(entries: *mut c_void, entry: *const SessionHistoryEntry) {
            // SAFETY: LibWeb passes the list below on, along with a live entry.
            unsafe { (*entries.cast::<Vec<Rc<SessionHistoryEntry>>>()).push(SessionHistoryEntry::from_raw(entry)) };
        }
        let mut entries_for_navigation_api = Vec::<Rc<SessionHistoryEntry>>::new();
        // SAFETY: The navigable and the entry are live, and the caller passes live descriptors.
        unsafe {
            web_html_local_navigable_session_history_entries_for_navigation_api(
                navigable.as_ptr(),
                application.entry_descriptors_for_navigation_api,
                Rc::as_ptr(&target_entry),
                (&raw mut entries_for_navigation_api).cast(),
                append,
            );
        }

        // AD-HOC: The Hub process looked targetEntry up again, and follows the entry a sync navigation that jumped the queue
        //         put in its slot. That entry is in entriesForNavigationAPI. See https://github.com/whatwg/html/issues/12961.
        // SAFETY: The caller passes the raw word of a live string.
        let target_entry_navigation_api_id =
            unsafe { Utf16String::from_raw_borrowed(application.target_entry_navigation_api_id) };
        let is_target_entry = |entry: &SessionHistoryEntry| {
            document_state_of(entry).cross_process_id() == application.target_entry_document_state_id
                && entry.navigation_api_id() == target_entry_navigation_api_id
        };
        if !is_target_entry(&target_entry) {
            target_entry = entries_for_navigation_api
                .iter()
                .find(|entry| is_target_entry(entry))
                .expect("the entries for the navigation API have the target entry")
                .clone();
        }

        // FIXME: 10. Let stickyActivationToCarryOver be false.

        continuation.hold_parser_start.set(application.hold_parser_start);
        if application.hold_parser_start {
            CONTINUATIONS_HOLDING_PARSER_START.with_borrow_mut(|continuations| {
                continuations.retain(|_, held| held.get().is_some());
                continuations.insert(IdKey(application.navigable_id), GcWeak::new(vm.heap(), continuation));
            });
        }
        Some(AfterPotentialUnloads {
            continuation,
            target_entry,
            script_history_length,
            script_history_index,
            entries_for_navigation_api: Rc::new(entries_for_navigation_api),
            // SAFETY: The caller passes live functions.
            history_entry_updates: unsafe { CppCell::from_raw(application.history_entry_updates.as_ptr()) },
            // SAFETY: As above.
            on_complete: unsafe { CppCell::from_raw(application.on_complete.as_ptr()) },
        })
    }

    /// # Safety
    ///
    /// What `application` points at must be live.
    // 11. If changingNavigableContinuation's update-only is true, or targetEntry's document is displayedDocument:
    unsafe fn apply_ui_changing_navigable_continuation(
        &self,
        vm: &Vm,
        operation_id: CrossProcessId,
        application: &FfiChangingNavigableContinuationApplication,
    ) {
        // SAFETY: Guaranteed by the caller.
        let Some(after_potential_unloads) =
            (unsafe { self.dequeue_ui_changing_navigable_continuation(vm, operation_id, application) })
        else {
            // SAFETY: Guaranteed by the caller.
            let on_complete = unsafe { CppCell::from_raw(application.on_complete.as_ptr()) };
            complete_continuation_without_activation(&on_complete);
            return;
        };
        let navigable = after_potential_unloads.continuation.navigable.clone();

        // 1. Set navigable's ongoing navigation to null.
        // NB: This mirrors the Hub process's transition in the local projection.
        navigable.as_local_navigable_ref().clear_ongoing_history_traversal();

        // 2. Queue a global task on the navigation and traversal task source given navigable's active window to perform
        //    afterPotentialUnloads.
        queue_apply_history_step_task(
            vm,
            &navigable,
            after_potential_unloads,
            |vm, after_potential_unloads| after_potential_unloads.run(vm),
            None,
        );
    }

    /// # Safety
    ///
    /// What `application` points at must be live.
    // 12. Otherwise:
    //     FIXME: 1. Assert: navigationType is not null.
    //     FIXME: 2. If all of the following are true:
    //                 * displayedDocument's relevant global object has sticky activation;
    //                 * displayedDocument's origin is same origin with targetEntry's document's origin;
    //                 * targetEntry's document's was created via cross-origin redirects is false; and
    //                 * navigationType is "reload", or both of the following are true:
    //                   * targetEntry's document state's initiator origin is not null and is same origin with
    //                     targetEntry's document's origin; and
    //                   * targetEntry's document state's was created via cross-origin redirects is false,
    //               then set stickyActivationToCarryOver to true.
    //     3. Deactivate displayedDocument, given userInvolvement, targetEntry, navigationType, and afterPotentialUnloads.
    // NB: The Hub process has unloaded every descendant subtree of displayedDocument. This is the task that unload a
    //     document and its descendants queues last, for displayedDocument.
    unsafe fn unload_displayed_document_and_apply_ui_changing_navigable_continuation(
        &self,
        vm: &Vm,
        operation_id: CrossProcessId,
        application: &FfiChangingNavigableContinuationApplication,
    ) {
        // SAFETY: Guaranteed by the caller.
        let Some(after_potential_unloads) =
            (unsafe { self.dequeue_ui_changing_navigable_continuation(vm, operation_id, application) })
        else {
            // SAFETY: Guaranteed by the caller.
            let on_complete = unsafe { CppCell::from_raw(application.on_complete.as_ptr()) };
            complete_continuation_without_activation(&on_complete);
            return;
        };

        // 6. Queue a global task on the navigation and traversal task source given document's relevant global object to
        //    perform the following steps:
        // NB: Use a null document so this remains runnable after displayedDocument becomes non-fully-active.
        queue_a_task(
            vm,
            TaskSource::NavigationAndTraversal,
            after_potential_unloads,
            |vm, after_potential_unloads| {
                let cx = on_main_thread(vm);
                let continuation = after_potential_unloads.continuation;
                let displayed_document = &continuation.displayed_document;

                // FIXME: 1. If firePageSwapSteps is given, then run firePageSwapSteps.

                // 2. Unload document, passing along newDocument if it is not null.
                // NB: A reused Window takes over the unload times when its new Document is created.
                if let Some(pending_document) = continuation.pending_target_document() {
                    if pending_document.takes_over_window_of(displayed_document) {
                        dom_bindings::set_document_window_is_taken_over_after_unload(cx, displayed_document.cell());
                    }
                    if let Some(document) = pending_document.document() {
                        dom_bindings::unload_a_document(cx, displayed_document.cell(), Some(document.cell()));
                    } else {
                        let unload = dom_bindings::unload_a_replaced_document(cx, displayed_document.cell());
                        continuation.unload_of_replaced_document.replace(unload);
                    }
                } else {
                    let target_document = continuation.target_document();
                    dom_bindings::unload_a_document(
                        cx,
                        displayed_document.cell(),
                        target_document.as_ref().map(CppDocument::cell),
                    );
                }

                // 3. If afterAllUnloads was given, then run it.
                after_potential_unloads.run(vm);
            },
        );
    }
}

/// # Safety
///
/// What `job` points at must be live.
unsafe fn run_ui_changing_navigable_history_job(
    vm: &Vm,
    executor: HistoryExecutorRef,
    operation_id: CrossProcessId,
    job: &FfiChangingNavigableHistoryJob<'_>,
    population: HistoryStepPopulation,
) {
    let navigation_type = job.navigation_type.copied().map(navigation_type_from_u8);
    // SAFETY: The caller passes a live function.
    let on_complete = unsafe { CppCell::from_raw(job.on_complete.as_ptr()) };

    // The job for the navigation this process finalizes takes the document it populated, and the entry a javascript: URL
    // created. Otherwise the job creates the entry.
    // NB: The update for a navigable's creation targets an entry the navigable retains, not the one the request gave.
    let (local_target_entry, pending_document) = {
        let mut history_operations = executor.history_operations.borrow_mut(vm);
        let operation = history_operations.entry(IdKey(operation_id)).or_default();
        if operation.local_target_navigable_id == Some(job.navigable_id) && navigation_type.is_some() {
            (operation.local_target_entry.clone(), operation.pending_document.clone())
        } else {
            (None, None)
        }
    };

    // AD-HOC: This process can destroy a navigable, or unload its document, before the Hub process removes it, which
    //         leaves no active window to queue the task on.
    let Some(navigable) = local_navigable_with_id(job.navigable_id)
        .filter(|navigable| !navigable.as_navigable_ref().has_been_destroyed() && navigable.active_window().is_some())
    else {
        complete_job(
            &on_complete,
            Some(ChangingNavigableHistoryStepJobDisposition::Skipped),
            false,
            None,
        );
        return;
    };

    // SAFETY: The caller passes the raw word of a live string, and a live descriptor.
    let claimed_target_entry = unsafe {
        let finalized_navigation_id = job
            .finalized_navigation_id
            .map(|&finalized_navigation_id| Utf16String::from_raw_borrowed(finalized_navigation_id));
        claim_ui_target_entry(
            vm,
            &navigable,
            local_target_entry,
            job.target_entry_descriptor,
            navigation_type,
            finalized_navigation_id.as_ref(),
            job.ongoing_navigation_is_traversal,
        )
    };

    executor
        .history_operations
        .borrow_mut(vm)
        .entry(IdKey(operation_id))
        .or_default()
        .changing_navigable_jobs
        .entry(IdKey(job.navigable_id))
        .or_default();

    queue_apply_history_step_task(
        vm,
        &navigable,
        ChangingNavigableHistoryJobTask {
            executor,
            operation_id,
            navigation_type,
            user_involvement: job.user_involvement,
            population,
            pending_document,
            claimed_target_entry,
            navigable: navigable.clone(),
            on_complete,
        },
        |vm, task| task.run(vm),
        None,
    );
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#attempt-to-populate-the-history-entry's-document
///
/// # Safety
///
/// What `job` points at must be live, and `population` a live HTML::NavigationPopulation, which this takes.
// NB: The Hub process chose this process to host the document it populated for a changing navigable's job, which another
//     process ran. This process creates the document, and holds the continuation that activates it.
unsafe fn populate_ui_history_entry_document(
    vm: &Vm,
    executor: HistoryExecutorRef,
    operation_id: CrossProcessId,
    job: &FfiChangingNavigableHistoryJob<'_>,
    population: *mut c_void,
) {
    let navigation_type = job.navigation_type.copied().map(navigation_type_from_u8);
    // SAFETY: The caller passes a live function.
    let on_complete = unsafe { CppCell::from_raw(job.on_complete.as_ptr()) };

    let navigable = local_navigable_with_id(job.navigable_id)
        .filter(|navigable| !navigable.as_navigable_ref().has_been_destroyed() && navigable.active_window().is_some());
    {
        let mut history_operations = executor.history_operations.borrow_mut(vm);
        let operation = history_operations.entry(IdKey(operation_id)).or_default();
        if navigable.is_some() {
            operation
                .changing_navigable_jobs
                .entry(IdKey(job.navigable_id))
                .or_default();
        }
    }
    let Some(navigable) = navigable else {
        complete_job(
            &on_complete,
            Some(ChangingNavigableHistoryStepJobDisposition::Skipped),
            false,
            None,
        );
        return;
    };

    let displayed_document = navigable
        .active_document()
        .expect("the navigable has an active document");
    // SAFETY: The caller passes a live descriptor.
    let target_entry = unsafe {
        claim_ui_target_entry(
            vm,
            &navigable,
            None,
            job.target_entry_descriptor,
            navigation_type,
            None,
            job.ongoing_navigation_is_traversal,
        )
    };
    let changing_navigable_continuation =
        CHANGING_NAVIGABLE_CONTINUATION_STATE_CLASS.allocate(vm, |_| ChangingNavigableContinuationState {
            displayed_document,
            target_entry,
            navigable: navigable.clone(),
            update_only: Cell::new(false),
            navigation_type,
            pending_document: None,
            hold_parser_start: Cell::new(false),
            target_document: GcRefCell::new(None),
            pending_target_document: GcRefCell::new(None),
            unload_of_replaced_document: RefCell::new(None),
            user_involvement: job.user_involvement,
        });

    // SAFETY: Guaranteed by the caller.
    unsafe {
        run_population_steps(
            vm,
            &navigable,
            population,
            AfterDocumentPopulated {
                executor,
                operation_id,
                changing_navigable_continuation,
                on_complete,
            },
        );
    }
}

/// # Safety
///
/// `population` must be a live HTML::NavigationPopulation, which this takes.
unsafe fn resume_history_navigation_population(
    vm: &Vm,
    executor: HistoryExecutorRef,
    operation_id: CrossProcessId,
    navigable_id: CrossProcessId,
    population: *mut c_void,
    on_complete: CppCell,
) {
    let continuation = executor
        .history_operations
        .borrow_mut(vm)
        .get_mut(&IdKey(operation_id))
        .and_then(|operation| operation.changing_navigable_jobs.get_mut(&IdKey(navigable_id)))
        .and_then(|job| job.awaiting_population.take());
    let Some(changing_navigable_continuation) = continuation else {
        complete_job(
            &on_complete,
            Some(ChangingNavigableHistoryStepJobDisposition::Skipped),
            false,
            None,
        );
        return;
    };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        run_population_steps(
            vm,
            &changing_navigable_continuation.navigable,
            population,
            AfterDocumentPopulated {
                executor,
                operation_id,
                changing_navigable_continuation,
                on_complete,
            },
        );
    }
}

#[unsafe(no_mangle)]
extern "C" fn web_rust_history_executor_create(page: &LentCppCell<cpp_class::Page>) -> NonNull<c_void> {
    HISTORY_EXECUTOR_CLASS
        .allocate(page.vm(), |_| HistoryExecutor {
            page: CppPage::from_lent(page),
            history_operations: GcRefCell::default(),
        })
        .as_non_null()
        .cast()
}

/// # Safety
///
/// `pending_document` must be a live HTML::PendingDocument, `local_target_entry` a live HTML::SessionHistoryEntry and
/// `on_complete` a live GC::Function<void(HTML::HistoryOperationOutcome)>, or null.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_rust_history_executor_record_history_operation(
    executor: HistoryExecutorRef,
    pending_document: *mut c_void,
    local_target_navigable_id: Option<&CrossProcessId>,
    local_target_entry: *const SessionHistoryEntry,
    on_complete: Option<&LentCppCell<cpp_class::Cell>>,
    operation_id: &mut CrossProcessId,
) {
    // SAFETY: Guaranteed by the caller.
    let state = unsafe {
        HistoryOperationState {
            pending_document: CppPendingDocument::from_nullable(pending_document),
            local_target_navigable_id: local_target_navigable_id.copied(),
            local_target_entry: (!local_target_entry.is_null())
                .then(|| SessionHistoryEntry::from_raw(local_target_entry)),
            on_complete: on_complete.map(CppCell::from_lent),
            changing_navigable_jobs: HashMap::new(),
        }
    };
    *operation_id = executor.record_history_operation(Vm::of_this_thread(), state);
}

#[unsafe(no_mangle)]
extern "C" fn web_rust_history_executor_revoke_history_operation(
    executor: HistoryExecutorRef,
    operation_id: &CrossProcessId,
) {
    executor.revoke_history_operation(*operation_id);
}

/// # Safety
///
/// `outcome` must be a live HTML::HistoryOperationOutcome, which this takes.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_rust_history_executor_complete_ui_history_operation(
    executor: HistoryExecutorRef,
    operation_id: &CrossProcessId,
    outcome: *mut c_void,
    target_entry_step: Option<&i32>,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        executor.complete_ui_history_operation(
            Vm::of_this_thread(),
            *operation_id,
            outcome,
            target_entry_step.copied(),
        );
    }
}

/// # Safety
///
/// What `job` points at must be live.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_rust_history_executor_run_ui_changing_navigable_history_job(
    executor: HistoryExecutorRef,
    operation_id: &CrossProcessId,
    job: &FfiChangingNavigableHistoryJob<'_>,
    population: u32,
) {
    let population = match population {
        0 => HistoryStepPopulation::None,
        1 => HistoryStepPopulation::UseProvidedSource,
        2 => HistoryStepPopulation::SnapshotActiveDocument,
        _ => unreachable!("LibWeb passes a HistoryStepPopulation"),
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { run_ui_changing_navigable_history_job(Vm::of_this_thread(), executor, *operation_id, job, population) };
}

/// # Safety
///
/// What `job` points at must be live, and `population` a live HTML::NavigationPopulation, which this takes.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_rust_history_executor_populate_ui_history_entry_document(
    executor: HistoryExecutorRef,
    operation_id: &CrossProcessId,
    job: &FfiChangingNavigableHistoryJob<'_>,
    population: *mut c_void,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { populate_ui_history_entry_document(Vm::of_this_thread(), executor, *operation_id, job, population) };
}

/// # Safety
///
/// `population` must be a live HTML::NavigationPopulation, which this takes.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_rust_history_executor_resume_history_navigation_population(
    executor: HistoryExecutorRef,
    operation_id: &CrossProcessId,
    navigable_id: &CrossProcessId,
    population: *mut c_void,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        resume_history_navigation_population(
            on_complete.vm(),
            executor,
            *operation_id,
            *navigable_id,
            population,
            CppCell::from_lent(on_complete),
        );
    }
}

/// # Safety
///
/// What `application` points at must be live.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_rust_history_executor_apply_ui_changing_navigable_continuation(
    executor: HistoryExecutorRef,
    operation_id: &CrossProcessId,
    application: &FfiChangingNavigableContinuationApplication,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe { executor.apply_ui_changing_navigable_continuation(Vm::of_this_thread(), *operation_id, application) };
}

/// # Safety
///
/// What `application` points at must be live.
#[unsafe(no_mangle)]
unsafe extern "C" fn web_rust_history_executor_unload_displayed_document_and_apply_ui_changing_navigable_continuation(
    executor: HistoryExecutorRef,
    operation_id: &CrossProcessId,
    application: &FfiChangingNavigableContinuationApplication,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        executor.unload_displayed_document_and_apply_ui_changing_navigable_continuation(
            Vm::of_this_thread(),
            *operation_id,
            application,
        );
    }
}

#[unsafe(no_mangle)]
extern "C" fn web_rust_history_executor_clear_ui_changing_navigable_ongoing_traversal(
    executor: HistoryExecutorRef,
    operation_id: &CrossProcessId,
    navigable_id: &CrossProcessId,
) {
    executor.clear_ui_changing_navigable_ongoing_traversal(*operation_id, *navigable_id);
}

#[unsafe(no_mangle)]
extern "C" fn web_rust_history_executor_cancel_held_parser_start(
    navigable_id: &CrossProcessId,
    document_id: &CrossProcessId,
) {
    cancel_held_parser_start(Vm::of_this_thread(), *navigable_id, *document_id);
}
