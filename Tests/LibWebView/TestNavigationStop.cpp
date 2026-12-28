/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include "PageServer.h"
#include <AK/AnyOf.h>
#include <AK/LexicalPath.h>
#include <AK/StringBuilder.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Promise.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebCommon/UIEvents/MouseButton.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>
#include <LibWebView/Application.h>
#include <LibWebView/ApplyHistoryStep.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/CanonicalNavigation.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/SingleWordHostLookup.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebDriverBiDi.h>

namespace {

class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    // A headless view reports an external URL handoff with an error dialog.
    virtual void display_error_dialog(StringView error_message) const override { m_error_dialogs.append(MUST(String::from_utf8(error_message))); }

    bool has_error_dialog_containing(StringView text) const
    {
        return any_of(m_error_dialogs, [&](auto const& message) { return message.contains(text); });
    }

private:
    mutable Vector<String> m_error_dialogs;
};

class TestFixture {
public:
    explicit TestFixture(StringView name)
        : m_environment(name)
        , m_application(MUST(m_environment.create_application<TestApplication>()))
        , m_theme(MUST(Gfx::load_system_theme(LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv).string())))
    {
    }

    NonnullOwnPtr<WebView::HeadlessWebView> create_view() const { return WebView::HeadlessWebView::create(m_theme, { 800, 600 }); }

    TestApplication& application() { return *m_application; }

    ByteString const& directory() const { return m_environment.directory(); }

private:
    Test::HeadlessTestEnvironment m_environment;
    NonnullOwnPtr<TestApplication> m_application;
    Core::AnonymousBuffer m_theme;
};

void spin_until(StringView what, Function<bool()> condition)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(30), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return condition() || !deadline->is_active(); });
    if (!condition()) {
        warnln("FAIL: {} did not happen within 30 seconds", what);
        VERIFY_NOT_REACHED();
    }
}

void load_page(WebView::HeadlessWebView& view, URL::URL const& url)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA bool loaded = false;
    view.on_load_finish = [&](URL::URL const& loaded_url) { loaded |= loaded_url == url; };
    view.load_from_browser_ui(url);
    spin_until("the page load"sv, [&] { return loaded; });
    view.on_load_finish = nullptr;
}

void mouse_down(WebView::ViewImplementation& view, Web::DevicePixelPoint position)
{
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseDown,
        .position = position,
        .screen_position = position,
        .button = Web::UIEvents::MouseButton::Primary,
        .buttons = Web::UIEvents::MouseButton::Primary,
        .click_count = 1,
        .browser_data = nullptr,
    });
    view.enqueue_input_event(Web::MouseEvent {
        .type = Web::MouseEvent::Type::MouseUp,
        .position = position,
        .screen_position = position,
        .button = Web::UIEvents::MouseButton::Primary,
        .click_count = 1,
        .browser_data = nullptr,
    });
}

Optional<Utf16String> uncommitted_navigation_id(WebView::HeadlessWebView& view)
{
    if (auto navigation = view.traversable().uncommitted_navigation())
        return navigation->navigation_id;
    return {};
}

// The page starts a navigation to web+test:<scheme_data> on a mouse press, alerts, and runs end_of_task later in the same task.
ByteString external_navigation_page(StringView scheme_data, StringView end_of_task)
{
    StringBuilder builder;
    builder.append(R"html(<!DOCTYPE html>
<div style="position:fixed;left:0;top:0;width:800px;height:600px"></div>
<script>
document.querySelector("div").onmousedown = () => {
    location.href = "web+test:)html"sv);
    builder.append(scheme_data);
    builder.append(R"html(";
    alert();
    )html"sv);
    builder.append(end_of_task);
    builder.append(R"html(
};
</script>)html"sv);
    return builder.to_byte_string();
}

// The press gives the page one request for an external URL, and the page's task ends once the UI process has seen it.
void press_to_start_external_navigation(Test::PageServer& server, WebView::HeadlessWebView& view)
{
    load_page(view, server.url("127.0.0.1"sv, "/page"sv));
    IGNORE_USE_IN_ESCAPING_LAMBDA bool alerted = false;
    view.on_request_alert = [&](auto const&, auto const&) { alerted = true; };
    mouse_down(view, { 400, 300 });
    spin_until("the page's alert"sv, [&] { return alerted; });
    view.on_request_alert = nullptr;
    EXPECT(uncommitted_navigation_id(view).has_value());
    view.alert_closed();
}

}

TEST_CASE(a_navigation_stopped_in_the_task_that_starts_it_hands_nothing_off)
{
    TestFixture fixture { "TestNavigationStopExternalStop"sv };
    auto page = external_navigation_page("stopped"sv, "window.stop();"sv);
    Test::PageServer server { [&](StringView) { return Test::PageResponse { .body = page }; } };
    auto view = fixture.create_view();
    press_to_start_external_navigation(server, *view);

    // A handoff comes before the navigation stops being uncommitted.
    spin_until("the navigation's end"sv, [&] { return !uncommitted_navigation_id(*view).has_value(); });
    if (fixture.application().has_error_dialog_containing("web+test:stopped"sv)) {
        warnln("FAIL: a navigation stopped in the task that started it was handed off");
        VERIFY_NOT_REACHED();
    }
}

TEST_CASE(a_navigation_replaced_in_the_task_that_starts_it_hands_nothing_off)
{
    TestFixture fixture { "TestNavigationStopExternalReplacement"sv };
    auto page = external_navigation_page("replaced"sv, "location.href = \"web+test:replacement\";"sv);
    Test::PageServer server { [&](StringView) { return Test::PageResponse { .body = page }; } };
    auto view = fixture.create_view();
    press_to_start_external_navigation(server, *view);

    spin_until("the replacement's handoff"sv, [&] { return fixture.application().has_error_dialog_containing("web+test:replacement"sv); });
    if (fixture.application().has_error_dialog_containing("web+test:replaced"sv)) {
        warnln("FAIL: a navigation replaced in the task that started it was handed off");
        VERIFY_NOT_REACHED();
    }
}

TEST_CASE(a_stop_for_a_navigation_that_another_replaced_leaves_the_other)
{
    TestFixture fixture { "TestNavigationStopLateStop"sv };
    Test::PageServer server { [&](StringView path) { return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path != "/page"sv }; } };
    auto view = fixture.create_view();
    auto page_url = server.url("127.0.0.1"sv, "/page"sv);
    load_page(*view, page_url);

    auto& page = view->page();
    auto navigable_id = view->traversable().id();
    auto& stub = static_cast<WebContentClientStub&>(page.client());

    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/first"sv));
    spin_until("the first navigation's start"sv, [&] { return uncommitted_navigation_id(*view).has_value(); });
    auto first_navigation_id = uncommitted_navigation_id(*view).release_value();

    view->load_from_browser_ui(server.url("127.0.0.1"sv, "/second"sv));
    spin_until("the second navigation's start"sv, [&] {
        auto navigation_id = uncommitted_navigation_id(*view);
        return navigation_id.has_value() && *navigation_id != first_navigation_id;
    });
    auto second_navigation_id = uncommitted_navigation_id(*view);

    // The page stopped the first navigation before it heard of the second.
    stub.did_stop_navigation(page.id(), navigable_id, first_navigation_id);
    EXPECT_EQ(uncommitted_navigation_id(*view), second_navigation_id);

    // A page that does not host the navigable's active document does not stop its navigation.
    auto other_view = fixture.create_view();
    load_page(*other_view, page_url);
    static_cast<WebContentClientStub&>(other_view->page().client()).did_stop_navigation(other_view->page().id(), navigable_id, *second_navigation_id);
    EXPECT_EQ(uncommitted_navigation_id(*view), second_navigation_id);

    stub.did_stop_navigation(page.id(), navigable_id, *second_navigation_id);
    EXPECT(!uncommitted_navigation_id(*view).has_value());
    EXPECT(!view->is_loading());
    EXPECT_EQ(view->url(), page_url);
}

TEST_CASE(a_stop_while_the_response_is_awaited_ends_the_navigation)
{
    TestFixture fixture { "TestNavigationStopAwaitedResponse"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool requested = false;
    Test::PageServer server { [&](StringView path) {
        requested |= path == "/held"sv;
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/held"sv };
    } };
    auto view = fixture.create_view();
    auto page_url = server.url("127.0.0.1"sv, "/page"sv);
    load_page(*view, page_url);

    view->run_javascript(MUST(String::formatted("location.href = '{}'", server.url("127.0.0.1"sv, "/held"sv))));
    spin_until("the navigation's request"sv, [&] { return requested; });
    view->run_javascript("window.stop()"_string);
    spin_until("the end of the stopped navigation"sv, [&] { return !uncommitted_navigation_id(*view).has_value(); });

    spin_until("the request's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
    EXPECT_EQ(view->url(), page_url);
}

namespace {

enum class StopFrom : u8 {
    Script,
    ScriptInTheTaskThatTraverses,
    Toolbar,
};

// Traverses back to an entry whose document is fetched again, and stops while the response is awaited.
void expect_stop_during_a_traversal(StringView name, StopFrom stop_from, bool expect_traversal)
{
    TestFixture fixture { name };
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t first_page_requests = 0;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold_first_page = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/first"sv)
            ++first_page_requests;
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/first"sv && hold_first_page };
    } };
    auto view = fixture.create_view();
    auto first_url = server.url("127.0.0.1"sv, "/first"sv);
    auto second_url = server.url("127.0.0.1"sv, "/second"sv);
    load_page(*view, first_url);
    load_page(*view, second_url);

    hold_first_page = true;
    auto requests_before_traversal = first_page_requests;
    switch (stop_from) {
    case StopFrom::Script:
        view->run_javascript("history.back()"_string);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        view->run_javascript("window.stop(); document.title = 'stopped'"_string);
        break;
    case StopFrom::ScriptInTheTaskThatTraverses:
        view->run_javascript("history.back(); window.stop(); document.title = 'stopped'"_string);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        break;
    case StopFrom::Toolbar:
        view->traverse_the_history_by_delta(-1);
        spin_until("the traversal's fetch"sv, [&] { return first_page_requests > requests_before_traversal; });
        view->stop_loading();
        break;
    }

    if (!expect_traversal) {
        spin_until("the request's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
        EXPECT_EQ(view->url(), second_url);
        return;
    }

    // The page reports its stop before the title it sets after it.
    spin_until("the page's stop"sv, [&] { return view->title() == "stopped"_utf16; });
    server.send_held_responses();
    spin_until("the traversal"sv, [&] { return view->url() == first_url; });
}

}

TEST_CASE(a_stop_from_script_leaves_a_traversal_pending)
{
    expect_stop_during_a_traversal("TestNavigationStopScriptTraversal"sv, StopFrom::Script, true);
    expect_stop_during_a_traversal("TestNavigationStopScriptTraversalSameTask"sv, StopFrom::ScriptInTheTaskThatTraverses, true);
}

TEST_CASE(a_stop_from_the_toolbar_abandons_a_traversal)
{
    expect_stop_during_a_traversal("TestNavigationStopToolbarTraversal"sv, StopFrom::Toolbar, false);
}

TEST_CASE(a_push_while_back_is_loading_keeps_the_activated_page_current)
{
    TestFixture fixture { "TestBackWhilePushing"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && path == "/a"sv };
    } };
    auto view = fixture.create_view();
    auto& tab = view->traversable();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    load_page(*view, a);
    load_page(*view, server.url("127.0.0.1"sv, "/b"sv));

    hold = true;
    view->traverse_the_history_by_delta(-1);
    spin_until("the pending Back to A"sv, [&] { return server.holds_a_response(); });
    view->run_javascript("history.pushState(null, '', '#new'); document.title = 'pushed'"_string);
    spin_until("the push on B"sv, [&] { return view->title() == "pushed"_utf16; });
    server.send_held_responses();
    spin_until("completion of Back"sv, [&] { return !tab.browser_history_traversal_for_testing().has_value(); });
    EXPECT_EQ(tab.active_document().creation_url(), a);
    EXPECT_EQ(tab.session_history().used_step_count(), 3u);
    EXPECT_EQ(tab.session_history().current_used_step_index(), 0u);
    EXPECT(view->can_navigate_forward());
    EXPECT(!view->can_navigate_back());
}

static void back_across_pushes(bool repeated)
{
    TestFixture fixture { "TestBackAcrossPush"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && path == "/b"sv };
    } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    load_page(*view, a);
    load_page(*view, server.url("127.0.0.1"sv, "/b"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/c"sv));

    hold = true;
    view->traverse_the_history_by_delta(-1);
    spin_until("the pending Back to B"sv, [&] { return server.holds_a_response(); });
    if (repeated) {
        view->run_javascript(R"(
            let count = 0;
            const timer = setInterval(() => {
                history.pushState(null, '', '#' + ++count);
                if (count === 4) document.title = 'pushed';
                if (count === 20) clearInterval(timer);
            }, 10);
        )"_string);
    } else {
        view->run_javascript("history.pushState(null, '', '#new'); document.title = 'pushed'"_string);
    }
    spin_until("the push on C"sv, [&] { return view->title() == "pushed"_utf16; });
    view->traverse_the_history_by_delta(-1);
    spin_until("the next Back to A"sv, [&] { return view->url() == a && !view->traversable().browser_history_traversal_for_testing().has_value(); });
    if (!repeated)
        EXPECT_EQ(view->traversable().session_history().used_step_count(), 4u);
    EXPECT_EQ(view->traversable().session_history().current_used_step_index(), 0u);
}

TEST_CASE(back_counts_from_the_loading_target_across_a_push)
{
    back_across_pushes(false);
}

TEST_CASE(back_counts_from_the_loading_target_while_the_page_keeps_pushing)
{
    back_across_pushes(true);
}

namespace {

bool wait_for_stop_result(Function<bool()> condition)
{
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(3), [] { });
    deadline->start();
    Core::EventLoop::current().spin_until([&] { return condition() || !deadline->is_active(); });
    return condition();
}

enum class TraversalDirection {
    Back,
    Forward,
};

}

enum class PendingLoad {
    ScriptBack,
    ScriptFrameBack,
    RestoredChild,
    RestoredGrandchild,
};

enum class BrowserAction {
    Back,
    Stop,
    Navigate,
    Reload,
    Menu,
};

static void interrupt_pending_history_load(PendingLoad pending, BrowserAction action)
{
    TestFixture fixture { "TestInterruptPendingHistoryLoad"sv };
    bool hold = false;
    unsigned requests = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/page"sv)
            return Test::PageResponse { .body = pending == PendingLoad::RestoredGrandchild ? "<iframe src=/parent></iframe>"sv : "<iframe src=/slow></iframe>"sv };
        if (path == "/parent"sv)
            return Test::PageResponse { .body = "<iframe src=/slow></iframe>"sv };
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && path == "/slow"sv && ++requests == 1 };
    } };
    auto view = fixture.create_view();
    auto& tab = view->traversable();
    auto url = [&](StringView path) { return server.url("127.0.0.1"sv, path); };
    load_page(*view, url("/start"sv));
    load_page(*view, url(pending == PendingLoad::ScriptBack ? "/slow"sv : "/page"sv));
    if (pending == PendingLoad::ScriptFrameBack) {
        view->run_javascript("frames[0].location = '/second'"_string);
        spin_until("the second frame entry"sv, [&] { return tab.session_history().current_used_step_index() == 2; });
    } else {
        load_page(*view, url("/last"sv));
    }
    hold = true;
    if (pending == PendingLoad::ScriptBack || pending == PendingLoad::ScriptFrameBack)
        view->run_javascript("history.back()"_string);
    else
        view->traverse_the_history_by_delta(-1);
    spin_until("the held history load"sv, [&] { return server.holds_a_response(); });
    EXPECT(view->is_loading());
    auto original_id = tab.active_document().id();
    auto original_url = tab.active_document().creation_url();
    switch (action) {
    case BrowserAction::Back:
        view->traverse_the_history_by_delta(-1);
        break;
    case BrowserAction::Stop:
        view->stop_loading();
        break;
    case BrowserAction::Navigate:
        view->load_from_browser_ui(url("/new"sv));
        break;
    case BrowserAction::Reload:
        view->reload();
        break;
    case BrowserAction::Menu:
        view->traverse_the_history_to_step(tab.session_history().used_steps().first());
        break;
    }
    auto expected = original_url;
    if (action == BrowserAction::Back || action == BrowserAction::Menu)
        expected = url("/start"sv);
    if (action == BrowserAction::Navigate)
        expected = url("/new"sv);
    auto drained = Core::Promise<Empty>::construct();
    tab.append_history_queue_steps([drained](auto done) {
        drained->resolve({});
        done->resolve({});
    });
    EXPECT(wait_for_stop_result([&] {
        return drained->is_resolved() && server.held_requests_were_cancelled() && tab.active_document().creation_url() == expected
            && (action != BrowserAction::Reload || tab.active_document().id() != original_id);
    }));
    if (action == BrowserAction::Stop)
        EXPECT_EQ(tab.active_document().id(), original_id);
    EXPECT_EQ(tab.active_document().creation_url(), expected);
    if (action == BrowserAction::Back || action == BrowserAction::Menu)
        EXPECT_EQ(tab.session_history().current_used_step_index(), 0u);
}

TEST_CASE(browser_actions_interrupt_a_script_back)
{
    for (auto action : { BrowserAction::Back, BrowserAction::Stop, BrowserAction::Navigate, BrowserAction::Reload, BrowserAction::Menu })
        interrupt_pending_history_load(PendingLoad::ScriptBack, action);
}

TEST_CASE(browser_actions_interrupt_a_script_back_in_a_frame)
{
    for (auto action : { BrowserAction::Back, BrowserAction::Stop, BrowserAction::Navigate, BrowserAction::Reload, BrowserAction::Menu })
        interrupt_pending_history_load(PendingLoad::ScriptFrameBack, action);
}

TEST_CASE(browser_actions_interrupt_a_restored_child)
{
    for (auto action : { BrowserAction::Back, BrowserAction::Stop, BrowserAction::Navigate, BrowserAction::Reload, BrowserAction::Menu })
        interrupt_pending_history_load(PendingLoad::RestoredChild, action);
}

TEST_CASE(back_interrupts_a_restored_grandchild)
{
    interrupt_pending_history_load(PendingLoad::RestoredGrandchild, BrowserAction::Back);
}

TEST_CASE(successful_navigation_back_does_not_abort_the_navigate_event)
{
    TestFixture fixture { "TestSuccessfulNavigationBack"sv };
    Test::PageServer server { [](StringView) {
        return Test::PageResponse { .body = "<script>document.title = sessionStorage.result ?? 'initial'</script>"sv };
    } };
    auto view = fixture.create_view();
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    load_page(*view, first);
    load_page(*view, server.url("127.0.0.1"sv, "/second"sv));
    view->run_javascript(R"JS(
        let signal;
        navigation.onnavigate = event => signal = event.signal;
        onpagehide = () => sessionStorage.result = 'aborted:' + signal?.aborted;
        navigation.back();
    )JS"_string);
    EXPECT(wait_for_stop_result([&] { return view->title() == "aborted:false"_utf16; }));
    EXPECT_EQ(view->url(), first);
}

enum class TraversalFailure {
    Stop,
    NoContent,
    Attachment,
};

static void reject_navigation_back(TraversalFailure failure)
{
    TestFixture fixture { "TestRejectNavigationBack"sv };
    bool returning = false;
    Test::PageServer server { [&](StringView path) {
        if (returning && path == "/first"sv) {
            if (failure == TraversalFailure::NoContent)
                return Test::PageResponse { .status = "204 No Content"sv };
            if (failure == TraversalFailure::Attachment)
                return Test::PageResponse { .headers = "Content-Disposition: attachment; filename=empty.txt\r\n"sv };
            return Test::PageResponse { .hold = true };
        }
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv };
    } };
    auto view = fixture.create_view();
    auto second = server.url("127.0.0.1"sv, "/second"sv);
    load_page(*view, server.url("127.0.0.1"sv, "/first"sv));
    load_page(*view, second);
    returning = true;
    view->run_javascript(R"JS(
        let signal;
        navigation.onnavigate = event => signal = event.signal;
        const result = navigation.back();
        Promise.allSettled([result.committed, result.finished]).then(results => {
            document.title = 'result:' + [signal?.aborted, ...results.map(r => r.reason?.name ?? r.status)].join(',');
        });
    )JS"_string);
    if (failure == TraversalFailure::Stop) {
        spin_until("the Navigation API request"sv, [&] { return server.holds_a_response(); });
        view->stop_loading();
    }
    EXPECT(wait_for_stop_result([&] { return view->title().starts_with("result:"_utf16); }));
    EXPECT_EQ(view->title(), "result:true,AbortError,AbortError"_utf16);
    EXPECT_EQ(view->url(), second);
    EXPECT_EQ(view->traversable().session_history().current_used_step_index(), 1u);
    returning = false;
    server.send_held_responses();
}

TEST_CASE(stop_rejects_both_navigation_back_promises)
{
    reject_navigation_back(TraversalFailure::Stop);
}

TEST_CASE(a_traversal_without_a_document_rejects_both_navigation_back_promises)
{
    reject_navigation_back(TraversalFailure::NoContent);
    reject_navigation_back(TraversalFailure::Attachment);
}

static void stop_with_a_request_in_the_displayed_document(TraversalDirection direction)
{
    TestFixture fixture { "TestStopDisplayedDocument"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool xhr_started = false;
    Test::PageServer server { [&](StringView path) {
        xhr_started |= path == "/xhr"sv;
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && (path == "/first"sv || path == "/second"sv || path == "/xhr"sv) };
    } };
    auto view = fixture.create_view();
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    auto second = server.url("127.0.0.1"sv, "/second"sv);
    load_page(*view, first);
    load_page(*view, second);
    if (direction == TraversalDirection::Forward) {
        view->traverse_the_history_by_delta(-1);
        spin_until("the starting page for Forward"sv, [&] { return view->url() == first && !view->is_loading(); });
    }
    hold = true;
    view->traverse_the_history_by_delta(direction == TraversalDirection::Back ? -1 : 1);
    spin_until("the pending traversal"sv, [&] { return server.holds_a_response(); });
    view->run_javascript("const xhr = new XMLHttpRequest(); xhr.open('GET', '/xhr'); xhr.send()"_string);
    spin_until("the displayed document's XHR"sv, [&] { return xhr_started; });
    view->stop_loading();
    EXPECT(wait_for_stop_result([&] { return server.held_requests_were_cancelled(); }));
    EXPECT_EQ(view->url(), direction == TraversalDirection::Back ? second : first);
}

TEST_CASE(toolbar_stop_cancels_the_displayed_documents_request_during_back)
{
    stop_with_a_request_in_the_displayed_document(TraversalDirection::Back);
}

TEST_CASE(toolbar_stop_cancels_the_displayed_documents_request_during_forward)
{
    stop_with_a_request_in_the_displayed_document(TraversalDirection::Forward);
}

namespace {

enum class FrameSetup {
    Simple,
    IntermediateEntry,
    Leaf,
    FrameEntry,
    GrandchildEntry,
    GrandchildEntryWithLeaf,
    SharedDocumentState,
};

struct PartialTraversal {
    TraversalDirection direction;
    TestFixture fixture { "TestStopPartialTraversal"sv };
    FrameSetup setup;
    bool hold_middle { false };
    bool return_no_content_for_b { false };
    bool hold_target_b { false };
    bool return_no_content_for_a { false };
    bool hold_displayed_a { false };
    bool hold_displayed_b { false };
    unsigned slow_requests { 0 };
    unsigned target_a_requests { 0 };
    unsigned displayed_a_requests { 0 };
    Test::PageServer server { [this](StringView path) {
        if (path == "/page"sv)
            return Test::PageResponse { .body = "<iframe src=/a1></iframe><iframe src=/b1></iframe>"sv };
        if (path == target_a())
            ++target_a_requests;
        if (path == displayed_a())
            ++displayed_a_requests;
        if (path == target_a() && return_no_content_for_a)
            return Test::PageResponse { .status = "204 No Content"sv };
        if ((path == displayed_a() && hold_displayed_a) || (path == "/mid"sv && hold_middle))
            return Test::PageResponse { .hold = true };
        if (path == target_b()) {
            ++slow_requests;
            if (return_no_content_for_b)
                return Test::PageResponse { .status = "204 No Content"sv };
            auto body = setup == FrameSetup::SharedDocumentState ? "<iframe src=/other></iframe>"sv : "<!DOCTYPE html>"sv;
            return Test::PageResponse { .body = body, .hold = hold_target_b };
        }
        if (path == "/nested"sv && (setup == FrameSetup::Leaf || setup == FrameSetup::GrandchildEntryWithLeaf))
            return Test::PageResponse { .body = "<iframe src=/leaf></iframe>"sv };
        if (path == displayed_b())
            return Test::PageResponse { .body = "<iframe src=/nested></iframe>"sv, .hold = hold_displayed_b };
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv };
    } };
    NonnullOwnPtr<WebView::HeadlessWebView> view = fixture.create_view();
    WebView::CanonicalTraversable& traversable = view->traversable();
    WebView::TraversableSessionHistory const& history = traversable.session_history();

    explicit PartialTraversal(TraversalDirection direction = TraversalDirection::Back, FrameSetup setup = FrameSetup::Simple)
        : direction(direction)
        , setup(setup)
    {
        load_page(*view, url("/start"sv));
        load_page(*view, url("/page"sv));
        bool has_future_entry = setup == FrameSetup::FrameEntry || setup == FrameSetup::GrandchildEntry || setup == FrameSetup::GrandchildEntryWithLeaf;
        if (has_future_entry) {
            auto writer = setup == FrameSetup::FrameEntry ? "frames[1]"sv : "frames[1][0]"sv;
            run_script(MUST(String::formatted("{}.history.pushState(null, '', '#future'); document.title = 'future'", writer)), "future"_utf16);
            wait_for_history();
        }
        view->run_javascript("frames[0].location = '/a2'"_string);
        spin_until("the first frame navigation"sv, [&] { return history.current_used_step_index() == (has_future_entry ? 3u : 2u); });
        if (setup == FrameSetup::IntermediateEntry) {
            run_script("document.querySelectorAll('iframe')[1].onload = () => document.title = 'middle'; frames[1].location = '/mid'"_string, "middle"_utf16);
            wait_for_history();
            EXPECT_EQ(history.current_used_step_index(), 3u);
        }
        view->run_javascript("frames[1].location = '/b2'"_string);
        spin_until("the second frame navigation"sv, [&] { return b().active_document().creation_url() == url("/b2"sv); });
        if (setup == FrameSetup::SharedDocumentState) {
            spin_until("the second frame's child"sv, [&] {
                return !b().children().is_empty() && b().children().first()->active_document().creation_url() == url("/other"sv);
            });
            wait_for_history();
            run_script(R"JS(
                frames[1][0].history.pushState(null, '', '#inside');
                frames[1].history.pushState(null, '', '#later');
                document.title = 'later';
            )JS"_string,
                "later"_utf16);
        }
        spin_until("the last history step"sv, [&] { return history.current_used_step_index() == last_index(); });
        if (direction == TraversalDirection::Forward) {
            wait_for_history();
            view->traverse_the_history_by_delta(-delta());
            spin_until("the starting step for Forward"sv, [&] { return history.current_used_step_index() == 1; });
        }
        spin_until("the nested frame"sv, [&] { return !b().children().is_empty(); });
        spin_until("the nested document"sv, [&] { return b().children().first()->active_document().creation_url() == url("/nested"sv); });
        if (setup == FrameSetup::Leaf || setup == FrameSetup::GrandchildEntryWithLeaf) {
            spin_until("the leaf document"sv, [&] {
                auto& children = b().children().first()->children();
                return !children.is_empty() && children.first()->active_document().creation_url() == url("/leaf"sv);
            });
        }
        wait_for_history();
    }

    unsigned last_index() const
    {
        if (setup == FrameSetup::SharedDocumentState)
            return 5;
        return setup == FrameSetup::Simple || setup == FrameSetup::Leaf ? 3 : 4;
    }
    int delta() const { return (direction == TraversalDirection::Back ? -1 : 1) * static_cast<int>(last_index() - 1); }
    StringView target_a() const { return direction == TraversalDirection::Back ? "/a1"sv : "/a2"sv; }
    StringView displayed_a() const { return direction == TraversalDirection::Back ? "/a2"sv : "/a1"sv; }
    StringView target_b() const { return direction == TraversalDirection::Back ? "/b1"sv : "/b2"sv; }
    StringView displayed_b() const { return direction == TraversalDirection::Back ? "/b2"sv : "/b1"sv; }

    URL::URL url(StringView path) const { return server.url("127.0.0.1"sv, path); }
    WebView::CanonicalNavigable& a() { return *traversable.children().first(); }
    WebView::CanonicalNavigable& b() { return *traversable.children().last(); }

    void run_script(String script, Utf16String const& title)
    {
        view->run_javascript(move(script));
        spin_until("the script's result"sv, [&] { return view->title() == title; });
    }

    void wait_for_history()
    {
        bool updated = false;
        traversable.append_history_queue_steps([&](auto promise) {
            updated = true;
            promise->resolve({});
        });
        spin_until("the end of the history updates"sv, [&] { return updated; });
    }

    void start_traversal()
    {
        hold_target_b = true;
        view->traverse_the_history_by_delta(delta());
        spin_until("one switched frame and one pending load"sv, [&] { return a().active_document().creation_url() == url(target_a()) && server.holds_a_response(); });
    }

    void stop_after_first_switch()
    {
        start_traversal();
        view->stop_loading();
        wait_for_history();
        spin_until("the pending frame's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
        hold_target_b = false;
        EXPECT_EQ(history.current_used_step_index(), direction == TraversalDirection::Back ? 1u : last_index());
        EXPECT_EQ(b().current_session_history_entry(), b().active_session_history_entry());
        EXPECT_EQ(b().active_document().creation_url(), url(displayed_b()));
    }

    void push_in_parent()
    {
        auto index = history.current_used_step_index();
        run_script("history.pushState(null, '', '#parent'); document.title = 'pushed'"_string, "pushed"_utf16);
        wait_for_history();
        EXPECT_EQ(history.current_used_step_index(), index + 1);
        EXPECT(!view->can_navigate_forward());
    }
};

}

static void check_writes_from_a_displayed_entry_removed_from_history(TraversalDirection direction, bool trim)
{
    PartialTraversal test { direction };
    test.stop_after_first_switch();
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    auto displayed = test.b().active_session_history_entry();
    auto key = displayed->navigation_api_key;
    test.run_script("window.oldEntry = frames[1].navigation.currentEntry; document.title = 'saved'"_string, "saved"_utf16);
    if (trim) {
        test.run_script("for (let i = 0; i < 55; ++i) history.pushState(null, '', '#parent' + i); document.title = 'trimmed'"_string, "trimmed"_utf16);
        test.wait_for_history();
    } else {
        test.push_in_parent();
    }
    EXPECT_EQ(test.b().active_session_history_entry(), displayed);
    EXPECT_EQ(test.b().current_session_history_entry(), displayed);
    test.run_script("document.title = 'identity:' + (frames[1].navigation.currentEntry === oldEntry)"_string, "identity:true"_utf16);
    test.run_script("frames[1].history.replaceState(null, '', '#replaced'); document.title = 'replaced'"_string, "replaced"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_session_history_entry()->url, test.url(MUST(String::formatted("{}#replaced", test.displayed_b()))));
    EXPECT_EQ(test.b().active_session_history_entry()->navigation_api_key, key);
    test.run_script("frames[1].history.pushState(null, '', '#pushed'); document.title = 'own-push'"_string, "own-push"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    EXPECT_EQ(test.b().active_session_history_entry()->url, test.url(MUST(String::formatted("{}#pushed", test.displayed_b()))));
    test.run_script("frames[1][0].history.pushState(null, '', '#child'); document.title = 'descendant-push'"_string, "descendant-push"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.b().children().first()->active_session_history_entry()->url, test.url("/nested#child"sv));
    EXPECT(test.history.used_step_count() <= WebView::TraversableSessionHistory::maximum_step_count);
    auto restored = test.fixture.create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(test.view->session_history_snapshot()));
    EXPECT(wait_for_stop_result([&] {
        auto const& children = restored->traversable().children();
        return children.size() == 2 && !children.last()->children().is_empty()
            && children.last()->children().first()->active_session_history_entry()->url == test.url("/nested#child"sv);
    }));
}

TEST_CASE(writes_after_a_parent_push_prunes_the_displayed_back_entry)
{
    check_writes_from_a_displayed_entry_removed_from_history(TraversalDirection::Back, false);
}

TEST_CASE(writes_after_a_parent_push_leaves_the_displayed_forward_entry)
{
    check_writes_from_a_displayed_entry_removed_from_history(TraversalDirection::Forward, false);
}

TEST_CASE(writes_after_trimming_the_displayed_back_entry)
{
    check_writes_from_a_displayed_entry_removed_from_history(TraversalDirection::Back, true);
}

TEST_CASE(writes_after_trimming_the_displayed_forward_entry)
{
    check_writes_from_a_displayed_entry_removed_from_history(TraversalDirection::Forward, true);
}

TEST_CASE(removing_and_recreating_a_child_of_a_pruned_displayed_entry)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    test.push_in_parent();
    auto displayed = test.b().active_session_history_entry();
    auto entries = test.history.get_session_history_entries(test.b());
    VERIFY(entries.has_value());
    EXPECT(!any_of(*entries, [&](auto const& entry) { return entry == displayed; }));
    test.run_script("frames[1].document.querySelector('iframe').remove(); document.title = 'removed'"_string, "removed"_utf16);
    EXPECT(wait_for_stop_result([&] { return test.b().children().is_empty(); }));
    test.wait_for_history();
    EXPECT(displayed->document_state->nested_histories.is_empty());
    test.view->run_javascript("const child = frames[1].document.createElement('iframe'); child.src = '/replacement'; frames[1].document.body.appendChild(child)"_string);
    EXPECT(wait_for_stop_result([&] {
        return test.b().children().size() == 1 && test.b().children().first()->active_document().creation_url() == test.url("/replacement"sv);
    }));
    test.wait_for_history();
    EXPECT_EQ(displayed->document_state->nested_histories.size(), 1u);
    test.run_script("frames[1][0].history.pushState(null, '', '#child'); document.title = 'pushed-child'"_string, "pushed-child"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.b().children().first()->active_session_history_entry()->url, test.url("/replacement#child"sv));
    EXPECT_EQ(displayed->document_state->nested_histories.size(), 1u);
}

static void check_a_later_traversal_retries_the_stopped_frame(TraversalDirection direction)
{
    PartialTraversal test { direction };
    test.stop_after_first_switch();
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    if (direction == TraversalDirection::Forward)
        test.push_in_parent();
    auto requests = test.slow_requests;
    test.view->traverse_the_history_by_delta(direction == TraversalDirection::Back ? 1 : -1);
    EXPECT(wait_for_stop_result([&] { return test.b().active_document().creation_url() == test.url(test.target_b()); }));
    test.wait_for_history();
    EXPECT(test.slow_requests > requests);
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
}

TEST_CASE(forward_retries_a_frame_stopped_during_back)
{
    check_a_later_traversal_retries_the_stopped_frame(TraversalDirection::Back);
}

TEST_CASE(back_retries_a_frame_stopped_during_forward)
{
    check_a_later_traversal_retries_the_stopped_frame(TraversalDirection::Forward);
}

TEST_CASE(a_reload_only_targets_its_writer_while_another_frame_is_loading)
{
    PartialTraversal test;
    test.start_traversal();
    auto entry = test.a().active_session_history_entry();
    entry->document_state->reload_pending = true;
    WebView::TraversableSessionHistory::HistoryStepTarget target { test.a().id(), entry };
    auto changing = test.history.get_all_navigables_whose_current_session_history_entry_will_change_or_reload(test.traversable, test.history.current_step(), target);
    auto crossing = test.history.get_all_navigables_that_might_experience_a_cross_document_traversal(test.traversable, test.history.current_step(), target);
    auto updating = test.history.get_all_navigables_that_only_need_history_object_length_index_update(test.traversable, test.history.current_step(), target);
    entry->document_state->reload_pending = false;
    EXPECT_EQ(changing.size(), 1u);
    EXPECT_EQ(crossing.size(), 1u);
    EXPECT(crossing.contains_slow(test.a().id()));
    EXPECT(updating.contains_slow(test.b().id()));
    EXPECT(updating.contains_slow(test.b().children().first()->id()));
    EXPECT(test.b().has_outstanding_history_load());
    test.view->stop_loading();
    test.wait_for_history();
}

TEST_CASE(replacing_a_displayed_descendant_during_its_parents_pending_traversal)
{
    PartialTraversal test;
    test.start_traversal();
    test.view->run_javascript("frames[1][0].location.replace('/replacement')"_string);
    EXPECT(wait_for_stop_result([&] {
        return test.b().children().first()->active_document().creation_url() == test.url("/replacement"sv);
    }));
    EXPECT(test.b().has_outstanding_history_load());
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b2"sv));
    test.view->stop_loading();
    test.wait_for_history();
}

static void interrupt_after_one_frame_switches(bool veto_next_back)
{
    PartialTraversal test;
    auto& view = test.view;
    auto const& history = test.history;
    auto& b = test.b();
    auto b1 = test.url("/b1"sv);
    auto b2 = test.url("/b2"sv);
    IGNORE_USE_IN_ESCAPING_LAMBDA bool prompted = false;
    if (veto_next_back) {
        view->on_request_before_unload = [&](auto const&, auto respond) {
            prompted = true;
            respond(false);
        };
        view->run_javascript("onbeforeunload = event => event.preventDefault(); onmousedown = () => document.title = 'activated'"_string);
        mouse_down(*view, { 400, 300 });
        spin_until("activation of the parent"sv, [&] { return view->title() == "activated"_utf16; });
    }
    test.start_traversal();
    EXPECT(view->is_loading());
    if (veto_next_back)
        view->traverse_the_history_by_delta(-1);
    else
        view->stop_loading();
    test.wait_for_history();
    spin_until("the pending frame's cancellation"sv, [&] { return test.server.held_requests_were_cancelled(); });
    EXPECT_EQ(prompted, veto_next_back);
    EXPECT(!view->is_loading());
    EXPECT_EQ(history.current_used_step_index(), 1u);
    EXPECT_EQ(b.current_session_history_entry()->url, b2);
    EXPECT_EQ(b.active_document().creation_url(), b2);
    EXPECT(view->can_navigate_forward());

    // Forward retries the second frame because it still displays /b2.
    auto requests = test.slow_requests;
    test.hold_target_b = false;
    view->traverse_the_history_by_delta(1);
    spin_until("the next step"sv, [&] { return history.current_used_step_index() == 2; });
    EXPECT_EQ(test.slow_requests, requests + 1);
    EXPECT_EQ(b.active_document().creation_url(), b1);
    view->traverse_the_history_by_delta(-1);
    spin_until("the first frame's original entry"sv, [&] { return history.current_used_step_index() == 1; });
    view->run_javascript("history.pushState(null, '', '#pushed'); history.replaceState(null, '', '#replaced')"_string);
    spin_until("the push and replacement"sv, [&] { return history.current_entry().url == test.server.url("127.0.0.1"sv, "/page#replaced"sv); });
    EXPECT_EQ(test.slow_requests, requests + 1);
    EXPECT_EQ(b.active_document().creation_url(), b1);

    // The displayed frame and its child share the new joint history length.
    test.wait_for_history();
    view->run_javascript("document.title = [history.length, frames[1].history.length].join(',')"_string);
    spin_until("the reported lengths"sv, [&] { return view->title().contains(u','); });
    EXPECT_EQ(view->title(), "3,3"_utf16);
    view->run_javascript("frames[1].history.pushState(null, '', '#child'); frames[1].history.replaceState(null, '', '#updated'); document.title = 'wrote'"_string);
    spin_until("the child's script"sv, [&] { return view->title() == "wrote"_utf16; });
    test.wait_for_history();
    EXPECT_EQ(b.active_session_history_entry()->url, test.server.url("127.0.0.1"sv, "/b1#updated"sv));
    EXPECT_EQ(history.used_step_count(), 4u);
    EXPECT_EQ(test.slow_requests, requests + 1);
}

TEST_CASE(stop_after_one_of_two_frames_has_switched)
{
    interrupt_after_one_frame_switches(false);
}

TEST_CASE(veto_a_back_after_one_of_two_frames_has_switched)
{
    interrupt_after_one_frame_switches(true);
}

static void stop_after_an_update_only_continuation(TraversalDirection direction)
{
    PartialTraversal test { direction };
    test.hold_target_b = true;
    test.return_no_content_for_a = true;
    auto index = test.history.current_used_step_index();
    test.view->traverse_the_history_by_delta(test.delta());
    spin_until("the 204 and the held response"sv, [&] { return test.target_a_requests == 2 && test.server.holds_a_response(); });
    spin_until("the update-only continuation"sv, [&] { return !test.a().ongoing_navigation().has<WebView::OngoingTraversal>(); });
    test.view->stop_loading();
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), index);
    EXPECT_EQ(test.a().current_session_history_entry(), test.a().active_session_history_entry());
    // pushState derives its synchronous length from the index visible in A.
    test.view->run_javascript("frames[0].history.pushState(null, '', '#probe'); document.title = 'length=' + frames[0].history.length"_string);
    spin_until("the synchronous history length"sv, [&] { return test.view->title().starts_with("length="_utf16); });
    EXPECT_EQ(test.view->title(), Utf16String::formatted("length={}", index + 2));
}

TEST_CASE(stop_after_an_update_only_frame_continuation)
{
    stop_after_an_update_only_continuation(TraversalDirection::Back);
}

TEST_CASE(stop_after_an_update_only_frame_continuation_during_forward)
{
    stop_after_an_update_only_continuation(TraversalDirection::Forward);
}

TEST_CASE(stopping_a_second_traversal_keeps_the_displayed_frames_history_index)
{
    PartialTraversal test { TraversalDirection::Forward };
    test.stop_after_first_switch();
    auto index = test.history.current_used_step_index();
    test.hold_displayed_a = true;
    test.view->traverse_the_history_by_delta(-test.delta());
    spin_until("the pending first frame and the already displayed second frame"sv, [&] {
        return test.server.holds_a_response() && test.b().current_session_history_entry() == test.b().active_session_history_entry()
            && test.view->page().history_requests().is_empty();
    });
    test.view->stop_loading();
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), index);
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));

    // The push uses the index in WebContent before the Hub can send another update.
    test.view->run_javascript("frames[1].history.pushState(null, '', '#probe'); document.title = 'length=' + frames[1].history.length"_string);
    spin_until("the synchronous history length"sv, [&] { return test.view->title().starts_with("length="_utf16); });
    EXPECT_EQ(test.view->title(), Utf16String::formatted("length={}", index + 2));
}

TEST_CASE(navigation_forward_to_the_selected_entry_after_stopping_forward)
{
    PartialTraversal test { TraversalDirection::Forward };
    test.stop_after_first_switch();
    auto requests = test.slow_requests;
    test.run_script("document.title = 'forward:' + frames[1].navigation.canGoForward; frames[1].navigation.forward()"_string, "forward:true"_utf16);
    EXPECT(wait_for_stop_result([&] { return test.b().active_document().creation_url() == test.url("/b2"sv); }));
    test.wait_for_history();
    EXPECT(test.slow_requests > requests);
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
}

static void push_in_parent_from_pagehide(TraversalDirection direction)
{
    PartialTraversal test { direction };
    auto requests = test.displayed_a_requests;
    test.hold_displayed_a = true;
    test.run_script("frames[0].onpagehide = () => { history.pushState(null, '', '#parent'); document.title = 'pushed'; }; document.title = 'armed'"_string, "armed"_utf16);
    test.start_traversal();
    spin_until("the push by the parent"sv, [&] { return test.view->title() == "pushed"_utf16; });
    test.view->stop_loading();
    // The queue must drain without fetching the document that just unloaded.
    auto drained = Core::Promise<Empty>::construct();
    test.traversable.append_history_queue_steps([drained](auto done) {
        drained->resolve({});
        done->resolve({});
    });
    EXPECT(wait_for_stop_result([&] { return drained->is_resolved(); }));
    test.hold_displayed_a = false;
    test.hold_target_b = false;
    test.server.send_held_responses();
    EXPECT_EQ(test.displayed_a_requests, requests);
    EXPECT_EQ(test.a().active_document().creation_url(), test.url(test.target_a()));
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#parent"sv));
}

TEST_CASE(parent_push_from_pagehide_during_a_partial_traversal)
{
    push_in_parent_from_pagehide(TraversalDirection::Back);
}

TEST_CASE(parent_push_from_pagehide_during_forward)
{
    push_in_parent_from_pagehide(TraversalDirection::Forward);
}

static void reload_after_stopping(TraversalDirection direction)
{
    for (bool push_in_parent : { false, true }) {
        PartialTraversal test { direction };
        test.stop_after_first_switch();
        if (push_in_parent)
            test.push_in_parent();
        auto index = test.history.current_used_step_index();
        auto original_id = test.b().active_document().id();
        test.run_script("frames[1].location.reload(); document.title = 'reloading'"_string, "reloading"_utf16);
        test.wait_for_history();
        EXPECT(wait_for_stop_result([&] { return test.b().active_document().id() != original_id; }));
        EXPECT_EQ(test.b().active_document().creation_url(), test.url(test.displayed_b()));
        EXPECT_EQ(test.history.current_used_step_index(), index);
    }
}

TEST_CASE(reload_the_displayed_frame_after_stopping_a_partial_traversal)
{
    reload_after_stopping(TraversalDirection::Back);
}

TEST_CASE(reload_the_displayed_frame_after_stopping_forward)
{
    reload_after_stopping(TraversalDirection::Forward);
}

static void replace_after_stopping(TraversalDirection direction)
{
    for (bool push_in_parent : { false, true }) {
        PartialTraversal test { direction };
        test.stop_after_first_switch();
        if (push_in_parent)
            test.push_in_parent();
        auto index = test.history.current_used_step_index();
        auto selected_key = test.b().current_session_history_entry()->navigation_api_key;
        test.view->run_javascript("frames[1].location.replace('/b3')"_string);
        auto target = test.url("/b3"sv);
        EXPECT(wait_for_stop_result([&] { return test.b().active_document().creation_url() == target; }));
        test.wait_for_history();
        EXPECT_EQ(test.history.current_used_step_index(), index);

        if (!push_in_parent)
            continue;
        EXPECT_EQ(test.b().active_session_history_entry()->navigation_api_key, selected_key);
        test.view->traverse_the_history_by_delta(-1);
        test.wait_for_history();
        EXPECT_EQ(test.history.current_used_step_index(), index - 1);
        EXPECT_EQ(test.b().active_document().creation_url(), test.url(test.target_b()));
        EXPECT_NE(test.b().active_session_history_entry()->navigation_api_key, selected_key);
        test.view->traverse_the_history_by_delta(1);
        test.wait_for_history();
        EXPECT_EQ(test.history.current_used_step_index(), index);
        EXPECT_EQ(test.b().active_document().creation_url(), test.url(test.target_b()));
    }
}

TEST_CASE(replace_the_displayed_frame_after_stopping_a_partial_traversal)
{
    replace_after_stopping(TraversalDirection::Back);
}

TEST_CASE(replace_the_displayed_frame_after_stopping_forward)
{
    replace_after_stopping(TraversalDirection::Forward);
}

static void check_beforeunload_after_stopping(TraversalDirection direction)
{
    PartialTraversal test { direction };
    test.stop_after_first_switch();
    if (direction == TraversalDirection::Forward)
        test.push_in_parent();
    test.run_script("window.fired = 0; frames[1].onbeforeunload = () => { ++window.fired; }; document.title = 'armed'"_string, "armed"_utf16);
    test.view->traverse_the_history_by_delta(direction == TraversalDirection::Back ? 1 : -1);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), direction == TraversalDirection::Back ? 2u : 3u);
    EXPECT_EQ(test.b().active_document().creation_url(), test.url(test.target_b()));
    test.view->run_javascript("document.title = 'events=' + window.fired"_string);
    spin_until("the event count"sv, [&] { return test.view->title().starts_with("events="_utf16); });
    EXPECT_EQ(test.view->title(), "events=1"_utf16);
}

TEST_CASE(beforeunload_when_forward_retries_a_stopped_frame)
{
    check_beforeunload_after_stopping(TraversalDirection::Back);
}

TEST_CASE(beforeunload_when_back_retries_a_stopped_frame)
{
    check_beforeunload_after_stopping(TraversalDirection::Forward);
}

static void push_in_grandchild(PartialTraversal& test, size_t expected_index)
{
    test.run_script("frames[1][0].history.pushState(null, '', '#child'); document.title = 'child'"_string, "child"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.b().children().first()->active_session_history_entry()->url, test.url("/nested#child"sv));
    EXPECT_EQ(test.history.current_used_step_index(), expected_index);
    EXPECT_EQ(test.history.used_step_count(), expected_index + 1);
    EXPECT(!test.view->can_navigate_forward());
}

TEST_CASE(grandchild_push_after_stopping_a_partial_traversal)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    push_in_grandchild(test, 2);
}

TEST_CASE(navigation_back_immediately_after_a_grandchild_push_after_stopping_back)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    test.view->run_javascript(R"JS(
        const child = frames[1][0];
        const nav = child.navigation;
        const old = nav.currentEntry;
        let disposed = 0;
        old.addEventListener('dispose', () => ++disposed);
        child.history.pushState(null, '', '#child');
        const pushed = nav.currentEntry;
        const result = nav.back();
        Promise.allSettled([result.committed, result.finished]).then(results => {
            document.title = 'result:' + results.map(r => r.reason?.name ?? r.status).join(',');
        });
    )JS"_string);
    EXPECT(wait_for_stop_result([&] { return test.view->title().starts_with("result:"_utf16); }));
    EXPECT_EQ(test.view->title(), "result:InvalidStateError,InvalidStateError"_utf16);
    test.wait_for_history();
    test.view->run_javascript(R"JS(
        document.title = 'entries:' + [disposed, nav.entries().length, nav.currentEntry === pushed,
            old.key !== pushed.key, nav.canGoBack].join(',');
    )JS"_string);
    spin_until("the grandchild's entries"sv, [&] { return test.view->title().starts_with("entries:"_utf16); });
    EXPECT_EQ(test.view->title(), "entries:1,1,true,true,false"_utf16);
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
}

TEST_CASE(grandchild_push_after_a_parent_push_after_stopping_back)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    test.push_in_parent();
    push_in_grandchild(test, 3);
}

static bool shows_grandchild(WebView::HeadlessWebView& view, URL::URL const& expected)
{
    auto const& children = view.traversable().children();
    if (children.size() != 2 || children.last()->children().size() != 1)
        return false;
    auto const& entry = children.last()->children().first()->active_session_history_entry();
    return entry && entry->url == expected;
}

TEST_CASE(forward_restores_a_grandchild_created_before_the_joint_step_commits)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    push_in_grandchild(test, 2);
    test.a().navigate(test.url("/a2"sv), {}, Web::Bindings::NavigationHistoryBehavior::Push);
    spin_until("the first frame's new visit"sv, [&] { return test.history.current_used_step_index() == 3; });

    test.view->traverse_the_history_by_delta(-2);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
    test.hold_displayed_a = true;
    test.view->traverse_the_history_by_delta(2);
    // Keep the old joint step current until B2 has created its child.
    EXPECT(wait_for_stop_result([&] { return test.server.holds_a_response() && !test.b().children().is_empty(); }));
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    test.hold_displayed_a = false;
    test.server.send_held_responses();
    test.wait_for_history();
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*test.view, test.url("/nested#child"sv)); }));
    EXPECT_EQ(test.history.current_used_step_index(), 3u);
}

TEST_CASE(a_cross_document_grandchild_push_keeps_its_current_entry_until_pagehide)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    test.view->run_javascript(R"JS(
        const child = frames[1][0];
        const nav = child.navigation;
        const old = nav.currentEntry;
        let disposed = false;
        old.addEventListener('dispose', () => disposed = true);
        child.onpagehide = () => {
            document.title = 'pagehide:' + [disposed, nav.currentEntry === old, nav.entries().includes(old)].join(',');
        };
        child.location.assign('/next');
    )JS"_string);
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*test.view, test.url("/next"sv)); }));
    test.wait_for_history();
    EXPECT_EQ(test.view->title(), "pagehide:false,true,true"_utf16);
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
}

static void queue_parent_push_after_stopping_back(bool navigate_grandchild)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    // Queue the synchronous push behind the cross-document finalizer so it can jump into the apply.
    RefPtr<Core::Promise<Empty>> resume;
    test.traversable.append_history_queue_steps([&](auto promise) { resume = move(promise); });
    spin_until("the paused history queue"sv, [&] { return !!resume; });
    auto& writer = navigate_grandchild ? *test.b().children().first() : test.a();
    writer.navigate(test.url("/next"sv), {}, Web::Bindings::NavigationHistoryBehavior::Push);
    spin_until("the queued cross-document navigation"sv, [&] { return writer.navigation_being_finalized(); });
    test.view->run_javascript("history.pushState(null, '', '#parent')"_string);
    spin_until("the queued parent push"sv, [&] { return !test.traversable.queued_same_document_session_history_entries(test.traversable).is_empty(); });
    resume->resolve({});
    test.wait_for_history();

    auto child = test.url(navigate_grandchild ? "/next"sv : "/nested"sv);
    auto sibling = test.url(navigate_grandchild ? "/a1"sv : "/next"sv);
    EXPECT_EQ(test.history.current_used_step_index(), 3u);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#parent"sv));
    EXPECT_EQ(test.a().active_document().creation_url(), sibling);
    EXPECT(shows_grandchild(*test.view, child));
    if (test.history.current_used_step_index() != 3)
        return;

    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    EXPECT_EQ(test.a().active_document().creation_url(), sibling);
    if (navigate_grandchild)
        EXPECT(shows_grandchild(*test.view, child));
    else
        EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
    test.view->traverse_the_history_by_delta(2);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#parent"sv));
    if (navigate_grandchild)
        EXPECT(wait_for_stop_result([&] { return shows_grandchild(*test.view, child); }));
    else
        EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
}

TEST_CASE(a_queued_parent_push_preserves_a_grandchild_navigation_after_stopping_back)
{
    queue_parent_push_after_stopping_back(true);
}

TEST_CASE(a_queued_parent_push_preserves_the_stopped_frame_during_a_sibling_navigation)
{
    queue_parent_push_after_stopping_back(false);
}

static void traverse_grandchild_push_after_stopping_forward(bool push_in_parent)
{
    PartialTraversal test { TraversalDirection::Forward };
    test.stop_after_first_switch();
    if (push_in_parent)
        test.push_in_parent();
    auto index = push_in_parent ? 3u : 2u;
    push_in_grandchild(test, index + 1);

    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), index);
    EXPECT(shows_grandchild(*test.view, test.url("/nested"sv)));
    test.view->traverse_the_history_by_delta(1);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), index + 1);
    EXPECT_EQ(test.a().active_document().creation_url(), test.url("/a2"sv));
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
    EXPECT(shows_grandchild(*test.view, test.url("/nested#child"sv)));

    // The original B1 must still be reachable before B2's step.
    test.view->traverse_the_history_by_delta(push_in_parent ? -2 : -1);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
    EXPECT(shows_grandchild(*test.view, test.url("/nested"sv)));
}

TEST_CASE(back_and_forward_after_a_grandchild_push_after_stopping_forward)
{
    traverse_grandchild_push_after_stopping_forward(false);
}

TEST_CASE(back_and_forward_after_parent_and_grandchild_pushes_after_stopping_forward)
{
    traverse_grandchild_push_after_stopping_forward(true);
}

static void restore_grandchild_push(PartialTraversal& test, size_t expected_index)
{
    push_in_grandchild(test, expected_index);
    auto restored = test.fixture.create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(test.view->session_history_snapshot()));
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*restored, test.url("/nested#child"sv)); }));
    EXPECT_EQ(restored->traversable().session_history().current_used_step_index(), test.history.current_used_step_index());
    EXPECT_EQ(restored->url(), test.history.current_entry().url);
    auto const& children = restored->traversable().children();
    if (children.size() == 2) {
        EXPECT_EQ(children.first()->active_document().creation_url(), test.a().active_document().creation_url());
        EXPECT_EQ(children.last()->active_document().creation_url(), test.b().active_document().creation_url());
    }
}

TEST_CASE(a_stopped_frames_own_push_after_back_preserves_the_previous_visit_and_its_live_child)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    test.run_script(R"JS(
        const frame = frames[1];
        const nav = frame.navigation;
        const previous = nav.entries()[0];
        const old = nav.currentEntry;
        const child = frame[0].navigation.currentEntry;
        let disposed = 0;
        old.addEventListener('dispose', () => ++disposed);
        frame.history.pushState(null, '', '#frame');
        const pushed = nav.currentEntry;
        document.title = 'pushed';
    )JS"_string,
        "pushed"_utf16);
    test.wait_for_history();
    test.view->run_javascript(R"JS(
        document.title = 'entries:' + [disposed, nav.entries().length, nav.entries()[0] === previous,
            nav.currentEntry === pushed, frame[0].navigation.currentEntry === child].join(',');
    )JS"_string);
    spin_until("the stopped frame's entries"sv, [&] { return test.view->title().starts_with("entries:"_utf16); });
    EXPECT_EQ(test.view->title(), "entries:1,2,true,true,true"_utf16);
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
    auto restored = test.fixture.create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(test.view->session_history_snapshot()));
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*restored, test.url("/nested"sv)); }));

    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
    test.view->traverse_the_history_by_delta(1);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_session_history_entry()->url, test.url("/b2#frame"sv));
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*test.view, test.url("/nested"sv)); }));
}

TEST_CASE(restore_a_push_by_the_stopped_frame_after_stopping_forward)
{
    PartialTraversal test { TraversalDirection::Forward };
    test.stop_after_first_switch();
    test.run_script("frames[1].history.pushState(null, '', '#frame'); document.title = 'frame'"_string, "frame"_utf16);
    test.wait_for_history();
    // The stopped frame's B2 was the only entry contributing the previous step.
    EXPECT_EQ(test.history.current_used_step_index(), 3u);
    auto restored = test.fixture.create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(test.view->session_history_snapshot()));
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*restored, test.url("/nested"sv)); }));
    auto const& children = restored->traversable().children();
    if (children.size() == 2)
        EXPECT_EQ(children.last()->active_session_history_entry()->url, test.url("/b1#frame"sv));

    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_session_history_entry()->url, test.url("/b1"sv));
    test.view->traverse_the_history_by_delta(1);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_session_history_entry()->url, test.url("/b1#frame"sv));
}

TEST_CASE(restore_a_grandchild_push_after_an_uninterrupted_back)
{
    PartialTraversal test { TraversalDirection::Forward };
    restore_grandchild_push(test, 2);
}

TEST_CASE(restore_a_grandchild_push_after_stopping_forward)
{
    PartialTraversal test { TraversalDirection::Forward };
    test.stop_after_first_switch();
    restore_grandchild_push(test, 3);
}

TEST_CASE(restore_parent_and_grandchild_pushes_after_stopping_forward)
{
    PartialTraversal test { TraversalDirection::Forward };
    test.stop_after_first_switch();
    test.push_in_parent();
    restore_grandchild_push(test, 4);
}

TEST_CASE(grandchild_push_after_a_204_during_forward)
{
    PartialTraversal test { TraversalDirection::Forward };
    test.return_no_content_for_b = true;
    test.view->traverse_the_history_by_delta(2);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), 3u);
    EXPECT_EQ(test.a().active_document().creation_url(), test.url("/a2"sv));
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
    test.return_no_content_for_b = false;
    restore_grandchild_push(test, 3);
}

TEST_CASE(a_grandchild_push_preserves_the_displayed_entry_and_disposes_the_removed_entries)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::IntermediateEntry };
    test.stop_after_first_switch();
    test.view->run_javascript(R"JS(
        const nav = frames[1].navigation;
        window.saved = nav.currentEntry;
        window.disposed = [];
        for (const entry of nav.entries())
            entry.addEventListener('dispose', () => disposed.push(entry.url.split('/').pop()));
        document.title = 'entries=' + nav.entries().length;
    )JS"_string);
    spin_until("the initial entries"sv, [&] { return test.view->title().starts_with("entries="_utf16); });
    EXPECT_EQ(test.view->title(), "entries=3"_utf16);
    push_in_grandchild(test, 3);
    test.view->run_javascript(R"JS(
        const current = frames[1].navigation.currentEntry;
        document.title = ['result', saved === current, saved.key === current.key, saved.id === current.id,
            frames[1].navigation.entries().length, disposed.sort(), history.length,
            frames[0].history.length, frames[1].history.length, frames[1][0].history.length].join(':');
    )JS"_string);
    spin_until("the remaining entries"sv, [&] { return test.view->title().starts_with("result:"_utf16); });
    EXPECT_EQ(test.view->title(), "result:true:true:true:1:b2,mid:4:4:4:4"_utf16);
    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.a().active_document().creation_url(), test.url("/a2"sv));
    EXPECT(shows_grandchild(*test.view, test.url("/nested"sv)));
    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.a().active_document().creation_url(), test.url("/a1"sv));
}

TEST_CASE(a_parent_push_disposes_only_the_visit_after_the_stopped_forward_target)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::IntermediateEntry };
    test.hold_middle = true;
    test.view->traverse_the_history_by_delta(2);
    spin_until("the first switch and pending middle visit"sv, [&] {
        return test.a().active_document().creation_url() == test.url("/a2"sv) && test.server.holds_a_response();
    });
    test.view->stop_loading();
    test.wait_for_history();
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    test.run_script(R"JS(
        const nav = frames[1].navigation;
        const [shown, selected] = nav.entries();
        const disposed = [];
        for (const visit of nav.entries())
            visit.addEventListener('dispose', () => disposed.push(new URL(visit.url).pathname));
        document.title = 'watching';
    )JS"_string,
        "watching"_utf16);
    test.push_in_parent();
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    EXPECT_EQ(test.b().active_session_history_entry()->url, test.url("/b1"sv));
    test.view->run_javascript("document.title = 'visits:' + [nav.entries().length, nav.currentEntry === shown, nav.entries()[1] === selected, disposed]"_string);
    spin_until("the remaining visits"sv, [&] { return test.view->title().starts_with("visits:"_utf16); });
    EXPECT_EQ(test.view->title(), "visits:2,true,true,/b2"_utf16);
}

static void parent_push_after_a_204_during_forward(bool replace)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::IntermediateEntry };
    test.return_no_content_for_b = true;
    test.view->traverse_the_history_by_delta(test.delta());
    test.wait_for_history();
    test.return_no_content_for_b = false;
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));

    test.push_in_parent();
    test.view->run_javascript("document.title = 'entries:' + frames[1].navigation.entries().map(e => new URL(e.url).pathname)"_string);
    spin_until("the iframe's entries after the parent push"sv, [&] { return test.view->title().starts_with("entries:"_utf16); });
    EXPECT_EQ(test.view->title(), "entries:/b1,/mid,/b2"_utf16);

    if (replace) {
        test.view->run_javascript("frames[1].location.replace('/b3')"_string);
        EXPECT(wait_for_stop_result([&] { return test.b().active_document().creation_url() == test.url("/b3"sv); }));
        test.wait_for_history();
    }

    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b2"sv));
    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/mid"sv));
}

TEST_CASE(a_parent_push_keeps_intermediate_frame_visits_after_a_204)
{
    parent_push_after_a_204_during_forward(false);
}

TEST_CASE(replacing_the_frame_after_a_parent_push_and_a_204_keeps_the_previous_visit)
{
    parent_push_after_a_204_during_forward(true);
}

TEST_CASE(the_history_limit_keeps_recent_visits_in_an_unaffected_stopped_frame)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::IntermediateEntry };
    test.stop_after_first_switch();
    auto original_steps = test.history.used_steps();
    auto middle_step = original_steps[3];
    test.run_script(R"JS(
        window.disposed = 0;
        for (const entry of frames[1].navigation.entries())
            entry.addEventListener('dispose', () => ++disposed);
        for (let i = history.length; i < 50; ++i)
            history.pushState(i, '', '#' + i);
        document.title = 'full';
    )JS"_string,
        "full"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.history.used_step_count(), test.history.maximum_step_count);

    // Only /start needs to go. B1, /mid and B2 are all newer.
    test.run_script("history.pushState(null, '', '#last'); document.title = 'last'"_string, "last"_utf16);
    test.wait_for_history();
    test.view->run_javascript("document.title = 'entries:' + frames[1].navigation.entries().length + ',disposed:' + disposed"_string);
    spin_until("the entries after eviction"sv, [&] { return test.view->title().starts_with("entries:"_utf16); });
    EXPECT_EQ(test.view->title(), "entries:3,disposed:0"_utf16);
    EXPECT_EQ(test.history.used_step_count(), test.history.maximum_step_count);
    EXPECT(!test.history.used_steps().contains_slow(original_steps.first()));
    EXPECT(test.history.used_steps().contains_slow(middle_step));
    test.view->traverse_the_history_to_step(middle_step);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/mid"sv));
}

TEST_CASE(parent_push_keeps_the_stopped_frames_own_forward_entries)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::IntermediateEntry };
    test.stop_after_first_switch();
    test.push_in_parent();
    EXPECT_EQ(test.history.used_step_count(), 6u);
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
}

TEST_CASE(parent_push_after_back_keeps_a_deep_displayed_subtree)
{
    PartialTraversal test { TraversalDirection::Back, FrameSetup::Leaf };
    test.stop_after_first_switch();
    test.push_in_parent();
    test.run_script("frames[1][0][0].history.pushState(null, '', '#deep'); document.title = 'deep'"_string, "deep"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), 3u);
    auto restored = test.fixture.create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(test.view->session_history_snapshot()));
    EXPECT(wait_for_stop_result([&] {
        if (!shows_grandchild(*restored, test.url("/nested"sv)))
            return false;
        auto& children = restored->traversable().children().last()->children().first()->children();
        return children.size() == 1 && children.first()->active_session_history_entry()->url == test.url("/leaf#deep"sv);
    }));
}

TEST_CASE(grandchild_push_while_a_second_traversal_claims_the_stopped_frame)
{
    PartialTraversal test { TraversalDirection::Back, FrameSetup::IntermediateEntry };
    test.stop_after_first_switch();
    test.hold_displayed_a = true;
    test.hold_middle = true;
    test.view->traverse_the_history_by_delta(2);
    spin_until("the second traversal"sv, [&] { return test.b().ongoing_navigation().has<WebView::OngoingTraversal>() && test.server.holds_a_response(); });
    test.run_script("frames[1][0].history.pushState(null, '', '#child'); document.title = 'child'"_string, "child"_utf16);
    test.view->stop_loading();
    test.wait_for_history();
    EXPECT(shows_grandchild(*test.view, test.url("/nested#child"sv)));
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
}

TEST_CASE(grandchild_push_during_a_reload_of_the_frame_left_displayed_by_stop)
{
    PartialTraversal test;
    test.stop_after_first_switch();
    auto original_document = test.b().active_document().id();
    test.hold_displayed_b = true;
    test.view->run_javascript("frames[1].location.reload()"_string);
    spin_until("the held reload"sv, [&] { return test.server.holds_a_response() && test.b().ongoing_navigation().has<WebView::OngoingTraversal>(); });
    test.run_script("frames[1][0].history.pushState(null, '', '#child'); document.title = 'child'"_string, "child"_utf16);
    test.hold_displayed_b = false;
    test.server.send_held_responses();
    test.wait_for_history();
    EXPECT_NE(test.b().active_document().id(), original_document);
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b2"sv));
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*test.view, test.url("/nested"sv)); }));
}

TEST_CASE(a_stopped_frames_own_push_discards_its_same_document_forward_entry)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::FrameEntry };
    test.stop_after_first_switch();
    test.view->run_javascript(R"JS(
        const frame = frames[1];
        const future = frame.navigation.entries().find(entry => entry.url.endsWith('#future'));
        let disposed = false;
        future.addEventListener('dispose', () => disposed = true);
        frame.history.pushState(null, '', '#branch');
        document.title = 'disposed=' + disposed;
    )JS"_string);
    spin_until("the frame's push"sv, [&] { return test.view->title().starts_with("disposed="_utf16); });
    EXPECT_EQ(test.view->title(), "disposed=true"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_session_history_entry()->url, test.url("/b1#branch"sv));
    auto entries = test.history.get_session_history_entries(test.b());
    VERIFY(entries.has_value());
    auto future = test.url("/b1#future"sv);
    EXPECT(!any_of(*entries, [&](auto const& entry) { return entry->url == future; }));
}

TEST_CASE(a_grandchild_push_after_stopping_forward_discards_its_own_forward_entries)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::GrandchildEntry };
    test.stop_after_first_switch();
    EXPECT(shows_grandchild(*test.view, test.url("/nested"sv)));
    test.run_script("document.title = 'before=' + frames[1][0].navigation.entries().length"_string, "before=2"_utf16);
    push_in_grandchild(test, 3);
    auto entries = test.history.get_session_history_entries(*test.b().children().first());
    VERIFY(entries.has_value());
    EXPECT_EQ(entries->size(), 2u);
    if (entries->size() != 2)
        return;
    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT(shows_grandchild(*test.view, test.url("/nested"sv)));
}

static void push_at_eviction_cutoff(bool same_document)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::GrandchildEntry };
    test.stop_after_first_switch();

    // The next push moves the cutoff onto the outgoing child's #future entry.
    auto pushes = test.history.maximum_step_count + 1 - test.history.used_step_count();
    test.run_script(MUST(String::formatted("for (let i = 0; i < {}; ++i) history.pushState(i, '', '#' + i); document.title = 'full'", pushes)), "full"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.history.used_step_count(), test.history.maximum_step_count);
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    auto target = test.url(same_document ? "/b1#branch"sv : "/b3"sv);
    if (same_document)
        test.run_script("frames[1].history.pushState(null, '', '#branch'); document.title = 'branch'"_string, "branch"_utf16);
    else
        test.view->run_javascript("frames[1].location = '/b3'"_string);
    EXPECT(wait_for_stop_result([&] { return test.b().active_session_history_entry()->url == target; }));
    test.wait_for_history();
    EXPECT_EQ(test.history.get_the_target_history_entry(test.b(), test.history.current_step()), test.b().active_session_history_entry().ptr());
    EXPECT(test.history.used_step_count() <= test.history.maximum_step_count);
    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    test.view->traverse_the_history_by_delta(1);
    test.wait_for_history();
    EXPECT_EQ(test.b().active_session_history_entry()->url, target);
}

TEST_CASE(a_cross_document_push_survives_eviction_of_the_outgoing_child)
{
    push_at_eviction_cutoff(false);
}

TEST_CASE(a_same_document_push_survives_eviction_of_a_child_entry)
{
    push_at_eviction_cutoff(true);
}

TEST_CASE(a_stopped_frame_survives_the_history_limit)
{
    PartialTraversal test { TraversalDirection::Forward };
    test.stop_after_first_switch();
    test.run_script("for (let i = 0; i < 55; ++i) history.pushState(i, '', '#' + i); document.title = 'full'"_string, "full"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.history.used_step_count(), 50u);
    push_in_grandchild(test, 49);
}

TEST_CASE(the_history_limit_keeps_the_displayed_grandchild_of_a_stopped_frame)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::GrandchildEntry };
    test.stop_after_first_switch();
    // Advance the oldest retained step to the grandchild's #future entry while B1 is still retained.
    auto pushes = test.history.maximum_step_count + 2 - test.history.used_step_count();
    test.run_script(MUST(String::formatted("for (let i = 0; i < {}; ++i) history.pushState(i, '', '#' + i); document.title = 'full'", pushes)), "full"_utf16);
    test.wait_for_history();
    EXPECT(shows_grandchild(*test.view, test.url("/nested"sv)));
    auto& grandchild = *test.b().children().first();
    auto retained = test.history.get_session_history_entries(grandchild);
    VERIFY(retained.has_value());
    EXPECT(!any_of(*retained, [&](auto const& entry) { return entry == grandchild.active_session_history_entry(); }));

    test.run_script("frames[1][0].history.pushState(null, '', '#branch'); document.title = 'branch'"_string, "branch"_utf16);
    test.wait_for_history();
    EXPECT(shows_grandchild(*test.view, test.url("/nested#branch"sv)));
    auto entries = test.history.get_session_history_entries(grandchild);
    VERIFY(entries.has_value());
    auto future = test.url("/nested#future"sv);
    auto has_future = any_of(*entries, [&](auto const& entry) { return entry->url == future; });
    EXPECT(!has_future);

    test.view->traverse_the_history_by_delta(-1);
    test.wait_for_history();
    EXPECT(shows_grandchild(*test.view, test.url("/nested#branch"sv)));
    auto restored = test.fixture.create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(test.view->session_history_snapshot()));
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*restored, test.url("/nested#branch"sv)); }));
}

static void leave_a_grandchild_with_only_a_later_entry(PartialTraversal& test)
{
    test.stop_after_first_switch();
    auto pushes = test.history.maximum_step_count + 2 - test.history.used_step_count();
    test.run_script(MUST(String::formatted("for (let i = 0; i < {}; ++i) history.pushState(i, '', '#' + i); document.title = 'full'", pushes)), "full"_utf16);
    test.wait_for_history();
    test.run_script("frames[1][0].history.pushState(null, '', '#branch'); document.title = 'branch'"_string, "branch"_utf16);
    test.wait_for_history();
    auto entries = test.history.get_session_history_entries(*test.b().children().first());
    VERIFY(entries.has_value());
    EXPECT_EQ(entries->size(), 1u);
}

TEST_CASE(a_cross_document_traversal_to_the_earliest_surviving_child_initializes_navigation)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::GrandchildEntry };
    leave_a_grandchild_with_only_a_later_entry(test);
    test.view->run_javascript("frames[1][0].location = '/elsewhere'"_string);
    spin_until("the other child document"sv, [&] { return shows_grandchild(*test.view, test.url("/elsewhere"sv)); });
    test.wait_for_history();
    test.view->traverse_the_history_by_delta(-3);
    auto activated = wait_for_stop_result([&] { return shows_grandchild(*test.view, test.url("/nested#branch"sv)); });
    EXPECT(activated);
    if (!activated)
        return;
    test.wait_for_history();
    test.run_script(R"JS(
        const nav = frames[1][0].navigation;
        document.title = JSON.stringify([
            nav.entries().filter(entry => entry === nav.currentEntry).length === 1,
            new Set(nav.entries().map(entry => entry.key)).size === nav.entries().length,
            nav.activation.entry === nav.currentEntry
        ]);
    )JS"_string,
        "[true,true,true]"_utf16);
}

TEST_CASE(a_descendant_push_after_multi_step_back_keeps_its_fallback_ancestor_reachable)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::GrandchildEntryWithLeaf };
    leave_a_grandchild_with_only_a_later_entry(test);
    test.view->traverse_the_history_by_delta(-2);
    test.wait_for_history();
    auto index = test.history.current_used_step_index();
    auto step = test.history.current_step();
    test.run_script("frames[1][0][0].history.pushState(null, '', '#leaf'); document.title = 'leaf-pushed'"_string, "leaf-pushed"_utf16);
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), index + 1);
    EXPECT_EQ(test.history.current_step(), step + 1);
    EXPECT(!test.view->can_navigate_forward());
    auto restored = test.fixture.create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(test.view->session_history_snapshot()));
    EXPECT(wait_for_stop_result([&] {
        auto const& frames = restored->traversable().children();
        if (frames.size() != 2 || frames.last()->children().is_empty())
            return false;
        auto const& children = frames.last()->children().first()->children();
        return children.size() == 1 && children.first()->active_session_history_entry()->url == test.url("/leaf#leaf"sv);
    }));
}

static void check_disposal_of_detached_child_history(bool trim)
{
    PartialTraversal test;
    test.run_script("frames[1][0].history.pushState(null, '', '#one'); frames[1][0].history.pushState(null, '', '#two'); document.title = 'child-visits'"_string, "child-visits"_utf16);
    test.wait_for_history();
    test.hold_target_b = true;
    test.view->traverse_the_history_by_delta(-4);
    spin_until("the partial traversal"sv, [&] { return test.a().active_document().creation_url() == test.url("/a1"sv) && test.server.holds_a_response(); });
    test.view->stop_loading();
    test.wait_for_history();
    test.hold_target_b = false;
    if (trim) {
        test.push_in_parent();
        auto old_document = test.b().children().first()->active_document().id();
        test.view->run_javascript("frames[1][0].location.reload()"_string);
        spin_until("the child reload before trimming"sv, [&] { return test.b().children().first()->active_document().id() != old_document; });
        test.wait_for_history();
    }
    test.run_script(R"JS(
        window.disposed = [];
        window.childKeys = frames[1][0].navigation.entries().map(entry => entry.key);
        for (const entry of frames[1][0].navigation.entries())
            entry.addEventListener('dispose', () => disposed.push(entry.key));
        document.title = 'watching';
    )JS"_string,
        "watching"_utf16);
    if (trim) {
        test.run_script("for (let i = 0; i < 55; ++i) history.pushState(i, '', '#trim' + i); document.title = 'trimmed'"_string, "trimmed"_utf16);
        test.wait_for_history();
    } else {
        test.push_in_parent();
    }
    test.view->run_javascript("document.title = 'disposed:' + disposed.length"_string);
    spin_until("the disposal count"sv, [&] { return test.view->title().starts_with("disposed:"_utf16); });
    EXPECT_EQ(test.view->title(), "disposed:0"_utf16);
    auto entries = test.history.get_session_history_entries(*test.b().children().first());
    VERIFY(entries.has_value());
    EXPECT_EQ(entries->size(), 3u);
    auto old_document = test.b().children().first()->active_document().id();
    test.view->run_javascript("frames[1][0].location.reload()"_string);
    spin_until("the child reload after pruning"sv, [&] { return test.b().children().first()->active_document().id() != old_document; });
    test.wait_for_history();
    test.run_script(R"JS(
        const nav = frames[1][0].navigation;
        document.title = JSON.stringify([
            nav.entries().every(entry => !disposed.includes(entry.key)),
            JSON.stringify(nav.entries().map(entry => entry.key)) === JSON.stringify(childKeys),
            nav.entries().filter(entry => entry === nav.currentEntry).length === 1,
            nav.activation.entry === nav.currentEntry
        ]);
    )JS"_string,
        "[true,true,true,true]"_utf16);
}

TEST_CASE(parent_push_does_not_dispose_untouched_detached_child_entries)
{
    check_disposal_of_detached_child_history(false);
}

TEST_CASE(history_limit_does_not_dispose_untouched_detached_child_entries)
{
    check_disposal_of_detached_child_history(true);
}

TEST_CASE(a_crashed_off_step_remote_frame_retries_the_selected_entry)
{
    PartialTraversal test;
    auto remote_url = test.server.url("localhost"sv, "/b2"sv);
    test.view->run_javascript(MUST(String::formatted("frames[1].location.replace('{}')", remote_url)));
    spin_until("the remote frame"sv, [&] { return test.b().active_document().creation_url() == remote_url && test.b().has_remote_host(); });
    test.wait_for_history();
    auto displayed = test.b().active_session_history_entry();
    test.hold_target_b = true;
    test.view->traverse_the_history_by_delta(-2);
    spin_until("the partial traversal before the crash"sv, [&] { return test.a().active_document().creation_url() == test.url("/a1"sv) && test.server.holds_a_response(); });
    test.view->stop_loading();
    test.wait_for_history();
    test.hold_target_b = false;
    EXPECT_EQ(test.b().current_session_history_entry(), displayed);
    EXPECT_NE(test.history.get_the_target_history_entry(test.b(), test.history.current_step()), displayed.ptr());
    auto host = test.b().active_document().host();
    VERIFY(host && host != test.traversable.display_page());
    host->client().shutdown();
    spin_until("the remote frame's stand-in"sv, [&] { return !test.b().has_remote_host(); });
    EXPECT(!test.view->crash_overlay_active());
    EXPECT_EQ(test.b().current_session_history_entry(), displayed);
    auto requests = test.slow_requests;
    test.view->traverse_the_history_by_delta(1);
    auto activated = wait_for_stop_result([&] { return test.b().active_document().creation_url() == test.url("/b1"sv); });
    EXPECT(activated);
    if (!activated)
        return;
    test.wait_for_history();
    EXPECT(test.slow_requests > requests);
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    test.run_script(R"JS(
        const nav = frames[1].navigation;
        document.title = JSON.stringify([
            nav.entries().filter(entry => entry === nav.currentEntry).length === 1,
            new Set(nav.entries().map(entry => entry.key)).size === nav.entries().length,
            nav.activation.entry === nav.currentEntry
        ]);
    )JS"_string,
        "[true,true,true]"_utf16);
}

TEST_CASE(the_history_limit_does_not_orphan_a_step_between_two_entries_for_the_same_document)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::SharedDocumentState };
    test.stop_after_first_switch();
    // B2 at 3 and B2#later at 5 share the child that pushed at 4.
    auto steps = test.history.used_steps();
    EXPECT_EQ(steps.size(), 6u);
    if (steps.size() != 6)
        return;
    auto* before = test.history.get_the_target_history_entry(test.b(), steps[3]);
    auto* after = test.history.get_the_target_history_entry(test.b(), steps[5]);
    VERIFY(before && after);
    EXPECT_NE(before, after);
    EXPECT_EQ(before->document_state, after->document_state);
    auto pushes = test.history.maximum_step_count + 3 - test.history.used_step_count();
    test.run_script(MUST(String::formatted("for (let i = 0; i < {}; ++i) history.pushState(i, '', '#' + i); document.title = 'full'", pushes)), "full"_utf16);
    test.wait_for_history();

    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
    EXPECT_EQ(test.b().active_document().creation_url(), test.url("/b1"sv));
    EXPECT(test.history.used_steps().contains_slow(steps[4]));
    EXPECT(!test.history.used_steps().contains_slow(steps[2]));
    EXPECT(test.history.used_step_count() <= test.history.maximum_step_count);
    auto restored = test.fixture.create_view();
    TRY_OR_FAIL(restored->restore_session_history_from_snapshot(test.view->session_history_snapshot()));
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*restored, test.url("/other#inside"sv)); }));
    EXPECT_EQ(restored->url(), test.history.current_entry().url);
}

TEST_CASE(replacing_the_displayed_entry_does_not_skip_disposal)
{
    PartialTraversal test { TraversalDirection::Forward, FrameSetup::IntermediateEntry };
    test.stop_after_first_switch();
    test.run_script(R"JS(
        window.disposed = 0;
        for (const entry of frames[1].navigation.entries().slice(1))
            entry.addEventListener('dispose', () => ++disposed);
        frames[1][0].history.pushState(null, '', '#child');
        frames[1].history.replaceState(null, '', '#new');
        document.title = 'replaced';
    )JS"_string,
        "replaced"_utf16);
    test.wait_for_history();
    test.view->run_javascript("document.title = 'entries=' + frames[1].navigation.entries().length + ',disposed=' + disposed"_string);
    spin_until("the disposal count"sv, [&] { return test.view->title().starts_with("entries="_utf16); });
    EXPECT_EQ(test.view->title(), "entries=1,disposed=2"_utf16);
    EXPECT_EQ(test.b().active_session_history_entry()->url, test.url("/b1#new"sv));
}

static void navigate_grandchild_after_stopping(TraversalDirection direction)
{
    PartialTraversal test { direction };
    test.stop_after_first_switch();
    auto index = test.history.current_used_step_index();
    auto& grandchild = *test.b().children().first();
    auto original_id = grandchild.active_document().id();
    test.view->run_javascript("frames[1][0].location.reload()"_string);
    EXPECT(wait_for_stop_result([&] { return grandchild.active_document().id() != original_id; }));
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), index);
    test.view->run_javascript("frames[1][0].location.replace('/replacement')"_string);
    EXPECT(wait_for_stop_result([&] { return shows_grandchild(*test.view, test.url("/replacement"sv)); }));
    test.wait_for_history();
    EXPECT_EQ(test.history.current_used_step_index(), index);
    EXPECT_EQ(test.b().current_session_history_entry(), test.b().active_session_history_entry());
}

TEST_CASE(reload_and_replace_a_grandchild_after_stopping_back)
{
    navigate_grandchild_after_stopping(TraversalDirection::Back);
}

TEST_CASE(reload_and_replace_a_grandchild_after_stopping_forward)
{
    navigate_grandchild_after_stopping(TraversalDirection::Forward);
}

TEST_CASE(a_top_level_204_keeps_the_displayed_step)
{
    TestFixture fixture { "TestTopLevel204"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool return_no_content = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/last"sv && return_no_content)
            return Test::PageResponse { .status = "204 No Content"sv };
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv };
    } };
    auto view = fixture.create_view();
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    load_page(*view, first);
    load_page(*view, server.url("127.0.0.1"sv, "/middle"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/last"sv));
    auto& history = view->traversable().session_history();
    view->traverse_the_history_by_delta(-2);
    spin_until("the first page"sv, [&] { return history.current_used_step_index() == 0; });
    return_no_content = true;
    view->traverse_the_history_by_delta(2);
    IGNORE_USE_IN_ESCAPING_LAMBDA bool done = false;
    view->traversable().append_history_queue_steps([&](auto promise) {
        done = true;
        promise->resolve({});
    });
    spin_until("the failed Forward"sv, [&] { return done; });
    EXPECT_EQ(history.current_used_step_index(), 0u);
    EXPECT_EQ(history.used_step_count(), 3u);
    EXPECT_EQ(view->traversable().current_session_history_entry()->url, first);
}

TEST_CASE(back_from_a_load_finish_callback_after_204_uses_the_displayed_step)
{
    TestFixture fixture { "TestBackAfter204Callback"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA unsigned middle_requests = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/middle"sv && ++middle_requests == 2)
            return Test::PageResponse { .status = "204 No Content"sv };
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv };
    } };
    auto view = fixture.create_view();
    load_page(*view, server.url("127.0.0.1"sv, "/first"sv));
    auto middle = server.url("127.0.0.1"sv, "/middle"sv);
    load_page(*view, middle);
    load_page(*view, server.url("127.0.0.1"sv, "/last"sv));
    bool pressed_again = false;
    view->on_load_finish = [&](auto const&) {
        if (pressed_again)
            return;
        pressed_again = true;
        view->traverse_the_history_by_delta(-1);
    };
    view->traverse_the_history_by_delta(-1);
    EXPECT(wait_for_stop_result([&] { return pressed_again && view->traversable().session_history().current_used_step_index() == 1u; }));
    EXPECT_EQ(view->url(), middle);
    view->on_load_finish = nullptr;
}

TEST_CASE(stopping_a_frame_traversal_aborts_its_navigate_event)
{
    PartialTraversal test;
    test.run_script(R"JS(
        frames[1].navigation.onnavigate = event => {
            window.signal = event.signal;
            document.title = 'navigating';
        };
        document.title = 'listening';
    )JS"_string,
        "listening"_utf16);
    test.hold_target_b = true;
    test.view->traverse_the_history_by_delta(-1);
    spin_until("a pending navigate event"sv, [&] { return test.server.holds_a_response() && test.view->title() == "navigating"_utf16; });
    test.view->stop_loading();
    test.wait_for_history();
    test.view->run_javascript("document.title = 'aborted=' + signal.aborted"_string);
    spin_until("the abort result"sv, [&] { return test.view->title().starts_with("aborted="_utf16); });
    EXPECT_EQ(test.view->title(), "aborted=true"_utf16);
}

TEST_CASE(stopping_a_frame_traversal_leaves_a_navigation_started_by_its_callback_alone)
{
    PartialTraversal test;
    test.hold_target_b = true;
    auto destination = test.url("/new"sv);
    test.view->traverse_the_history_by_delta(-1, [&] { test.view->load(test.traversable.prepare_navigation(destination)); });
    spin_until("the frame request"sv, [&] { return test.server.holds_a_response(); });
    test.view->stop_loading();
    EXPECT(wait_for_stop_result([&] { return test.traversable.active_document().creation_url() == destination; }));
}

TEST_CASE(stop_keeps_a_back_requested_by_the_loading_state_callback)
{
    TestFixture fixture { "TestBackFromStop"sv };
    Test::PageServer server { [](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/held"sv };
    } };
    auto view = fixture.create_view();
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    load_page(*view, first);
    load_page(*view, server.url("127.0.0.1"sv, "/second"sv));
    view->run_javascript("location.href = '/held'"_string);
    spin_until("the pending navigation"sv, [&] { return server.holds_a_response(); });

    IGNORE_USE_IN_ESCAPING_LAMBDA bool requested_back = false;
    view->on_loading_state_change = [&](bool loading) {
        if (!loading && !requested_back) {
            requested_back = true;
            view->traverse_the_history_by_delta(-1);
        }
    };
    view->stop_loading();
    view->on_loading_state_change = nullptr;
    EXPECT(requested_back);
    IGNORE_USE_IN_ESCAPING_LAMBDA bool done = false;
    view->traversable().append_history_queue_steps([&](auto promise) {
        done = true;
        promise->resolve({});
    });
    spin_until("the end of the Back request"sv, [&] { return done; });
    EXPECT_EQ(view->traversable().active_document().creation_url(), first);
}

TEST_CASE(retrying_an_abandoned_frame_traversal)
{
    TestFixture fixture { "TestRetryFrameTraversal"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer server { [&](StringView path) {
        if (path == "/page"sv)
            return Test::PageResponse { .body = "<iframe src=/first></iframe>"sv };
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && path == "/first"sv };
    } };
    auto view = fixture.create_view();
    load_page(*view, server.url("127.0.0.1"sv, "/page"sv));
    auto& traversable = view->traversable();
    auto& child = *traversable.children().first();
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    auto second = server.url("127.0.0.1"sv, "/second"sv);
    view->run_javascript("frames[0].location = '/second'"_string);
    spin_until("the second frame entry"sv, [&] { return child.active_document().creation_url() == second && traversable.session_history().current_used_step_index() == 1; });

    hold = true;
    view->traverse_the_history_by_delta(-1);
    spin_until("the frame traversal"sv, [&] { return server.holds_a_response(); });
    view->traverse_the_history_by_delta(1);
    spin_until("the reversal"sv, [&] { return !traversable.browser_history_traversal_for_testing().has_value() && server.held_requests_were_cancelled(); });
    EXPECT_EQ(child.current_session_history_entry(), child.active_session_history_entry());

    hold = false;
    view->traverse_the_history_by_delta(-1);
    spin_until("the retried traversal"sv, [&] { return child.active_document().creation_url() == first; });
}

namespace {

struct FrameTraversal {
    TestFixture fixture { "TestFrameTraversal"sv };
    StringView held_path;
    StringView with_grandchild;
    unsigned first_frame_requests { 0 };
    unsigned second_frame_requests { 0 };
    bool no_content { false };
    bool hold_for_sniffing { false };
    Test::PageServer server { [this](StringView path) {
        if (path == "/one"sv)
            ++first_frame_requests;
        if (path == "/two"sv)
            ++second_frame_requests;
        if (path == "/page"sv)
            return Test::PageResponse { .body = "<iframe src=/one></iframe>"sv };
        if (path == held_path && hold_for_sniffing)
            return Test::PageResponse { .content_type = "unknown/unknown"sv, .body = "<!DOCTYPE html>"sv, .hold_last_byte = true };
        if (path == held_path && no_content)
            return Test::PageResponse { .status = "204 No Content"sv, .hold = true };
        auto body = path == with_grandchild ? "<iframe src=/c1></iframe>"sv : "<!DOCTYPE html>"sv;
        return Test::PageResponse { .body = body, .hold = path == held_path };
    } };
    NonnullOwnPtr<WebView::HeadlessWebView> view = fixture.create_view();
    WebView::CanonicalTraversable& tab = view->traversable();
    WebView::TraversableSessionHistory const& history = tab.session_history();

    explicit FrameTraversal(StringView with_grandchild = {})
        : with_grandchild(with_grandchild)
    {
        load_page(*view, url("/page"sv));
        drain();
    }

    URL::URL url(StringView path) { return server.url("127.0.0.1"sv, path); }
    WebView::CanonicalNavigable& frame() { return *tab.children().first(); }

    void drain()
    {
        bool done = false;
        tab.append_history_queue_steps([&](auto promise) {
            done = true;
            promise->resolve({});
        });
        spin_until("the end of the history queue"sv, [&] { return done; });
    }

    void navigate(URL::URL const& destination)
    {
        auto title = Utf16String::formatted("loaded {}", destination);
        view->run_javascript(MUST(String::formatted(R"JS(
            document.querySelector('iframe').addEventListener('load', () => document.title = 'loaded {}', {{ once: true }});
            frames[0].location = '{}';
        )JS",
            destination, destination)));
        spin_until("the iframe load"sv, [&] { return view->title() == title; });
        drain();
    }

    void traverse(int delta)
    {
        view->traverse_the_history_by_delta(delta);
        drain();
    }

    void hold_traversal(int delta = 1)
    {
        held_path = delta > 0 ? "/two"sv : "/one"sv;
        view->traverse_the_history_by_delta(delta);
        spin_until("the iframe traversal request"sv, [&] { return server.holds_a_response(); });
    }

    void push(String script = "history.pushState(null, '', '#new')"_string)
    {
        view->run_javascript(MUST(String::formatted("{}; document.title = 'pushed'", script)));
        spin_until("the parent push"sv, [&] { return view->title() == "pushed"_utf16; });
    }

    void release()
    {
        held_path = {};
        server.send_held_responses();
        wait_for_frame_traversals();
    }

    void wait_for_frame_traversals()
    {
        drain();
        spin_until("the remaining frame loads"sv, [&] { return !tab.is_loading_child_for_traversal(); });
        drain();
    }

    void expect_frame(StringView path)
    {
        EXPECT_EQ(frame().active_session_history_entry()->url, url(path));
        EXPECT_EQ(frame().current_session_history_entry(), frame().active_session_history_entry());
        EXPECT_EQ(history.get_the_target_history_entry(frame(), history.current_step()), frame().active_session_history_entry().ptr());
    }
};

}

TEST_CASE(removing_the_frame_that_owns_the_current_step_normalizes_the_commit)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    test.view->run_javascript("document.querySelector('iframe').remove()"_string);
    spin_until("the removed history owner"sv, [&] { return test.tab.children().is_empty(); });
    test.drain();
    EXPECT_EQ(test.history.current_used_step_index(), 0u);
    EXPECT_EQ(test.history.used_step_count(), 1u);
    test.view->run_javascript("document.title = 'length:' + history.length"_string);
    spin_until("the remaining document's history length"sv, [&] { return test.view->title().starts_with("length:"_utf16); });
    EXPECT_EQ(test.view->title(), "length:1"_utf16);
}

TEST_CASE(a_parent_push_keeps_a_pending_frame_forward)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.view->run_javascript(R"JS(
        const target = frames[0].navigation.entries().at(-1);
        const { key, id } = target;
        let disposals = 0;
        target.addEventListener('dispose', () => ++disposals);
        document.title = 'watching';
    )JS"_string);
    spin_until("the dispose listener"sv, [&] { return test.view->title() == "watching"_utf16; });
    test.hold_traversal();
    test.push();
    test.release();

    test.expect_frame("/two"sv);
    test.view->run_javascript(R"JS(
        const entry = frames[0].navigation.currentEntry;
        document.title = 'result:' + [disposals, entry.key === key, entry.id === id].join(',');
    )JS"_string);
    spin_until("the iframe's Navigation API entry"sv, [&] { return test.view->title().starts_with("result:"_utf16); });
    EXPECT_EQ(test.view->title(), "result:1,true,true"_utf16);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT_EQ(test.history.used_step_count(), 2u);
    EXPECT(!test.view->can_navigate_forward());

    // Back undoes the parent's push. It must not also undo the iframe's navigation.
    test.traverse(-1);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    test.expect_frame("/two"sv);
    test.traverse(1);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    test.expect_frame("/two"sv);
}

TEST_CASE(replacing_the_displayed_entry_during_frame_forward_keeps_the_latest_parent_push)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.held_path = "/two"sv;
    test.view->run_javascript(R"JS(
        const { committed, finished } = frames[0].navigation.forward();
        committed.catch(() => {});
        finished.catch(() => {});
    )JS"_string);
    spin_until("the Navigation API Forward"sv, [&] { return test.server.holds_a_response(); });
    test.push(R"JS(
        frames[0].history.replaceState(null, '', '#replaced');
        history.pushState(null, '', '#first');
        history.pushState(null, '', '#second');
    )JS"_string);
    test.release();
    test.expect_frame("/two"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#second"sv));
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
    test.traverse(-1);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#first"sv));
    test.expect_frame("/two"sv);
}

TEST_CASE(a_pending_frame_forward_survives_pushes_by_the_frame_and_its_parent)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.push(R"JS(
        frames[0].history.pushState(null, '', '#own');
        history.pushState(null, '', '#new');
    )JS"_string);
    test.release();

    test.expect_frame("/two"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    test.traverse(-1);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    test.expect_frame("/two"sv);
}

TEST_CASE(a_parent_push_keeps_a_pending_frame_back_with_a_reachable_target)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.hold_traversal(-1);
    test.push();
    test.release();

    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_used_step_index(), 0u);
    test.traverse(2);
    test.expect_frame("/two"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
}

TEST_CASE(a_parent_push_does_not_commit_a_stopped_frame_forward)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.push();
    test.view->stop_loading();
    EXPECT(wait_for_stop_result([&] { return !test.tab.browser_history_traversal_for_testing().has_value(); }));
    test.release();
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT(!test.view->can_navigate_forward());
}

TEST_CASE(a_frame_removed_after_a_parent_push_cannot_finish_forward)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.push("history.pushState(null, '', '#new'); document.querySelector('iframe').remove()"_string);
    spin_until("iframe removal"sv, [&] { return test.tab.children().is_empty(); });
    test.release();
    EXPECT(test.tab.children().is_empty());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT_EQ(test.history.used_step_count(), 2u);
    EXPECT(!test.view->can_navigate_forward());
}

TEST_CASE(a_parent_push_does_not_commit_a_frame_forward_with_no_content)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.no_content = true;
    test.hold_traversal();
    test.push();
    test.release();
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT(!test.view->can_navigate_forward());
}

static void frame_traversal_across_the_history_limit(TraversalDirection direction)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    if (direction == TraversalDirection::Forward)
        test.traverse(-1);
    test.hold_traversal(direction == TraversalDirection::Forward ? 1 : -1);

    // Both original steps are gone by the time the iframe responds.
    test.push("for (let i = 0; i < 55; ++i) history.pushState(i, '', '#' + i)"_string);
    test.release();
    auto destination = direction == TraversalDirection::Forward ? "/two"sv : "/one"sv;
    test.expect_frame(destination);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#54"sv));
    EXPECT_EQ(test.history.used_step_count(), test.history.maximum_step_count);
    EXPECT_EQ(test.history.current_used_step_index(), test.history.maximum_step_count - 1);
    test.traverse(-1);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#53"sv));
    test.expect_frame(destination);
}

TEST_CASE(a_frame_forward_survives_parent_pushes_past_the_history_limit)
{
    frame_traversal_across_the_history_limit(TraversalDirection::Forward);
}

TEST_CASE(a_frame_back_finishes_after_parent_pushes_evict_its_step)
{
    frame_traversal_across_the_history_limit(TraversalDirection::Back);
}

enum class EvictedBack {
    NoTraversal,
    Stop,
    NoContent,
};

static void check_eviction_of_an_iframe_back_entry(EvictedBack action)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    // Fill the list in this frame so the very first parent push evicts /one.
    test.view->run_javascript(R"JS(
        const nav = frames[0].navigation;
        const first = nav.entries()[0];
        let disposed = 0;
        first.addEventListener('dispose', () => ++disposed);
        for (let i = 0; i < 48; ++i)
            frames[0].history.pushState(i, '', '#' + i);
        const displayed = nav.currentEntry;
        document.title = 'full:' + [new URL(first.url).pathname, nav.entries().length];
    )JS"_string);
    spin_until("the full frame history"sv, [&] { return test.view->title().starts_with("full:"_utf16); });
    test.drain();
    EXPECT_EQ(test.view->title(), "full:/one,50"_utf16);
    EXPECT_EQ(test.history.used_step_count(), test.history.maximum_step_count);
    if (action != EvictedBack::NoTraversal) {
        test.no_content = action == EvictedBack::NoContent;
        test.hold_traversal(-49);
    }
    test.push();
    test.drain();
    auto entries = test.history.get_session_history_entries(test.frame());
    VERIFY(entries.has_value());
    EXPECT_EQ(entries->size(), 49u);
    EXPECT_EQ(entries->first()->url, test.url("/two"sv));
    if (action == EvictedBack::Stop) {
        test.view->stop_loading();
        test.wait_for_frame_traversals();
    }
    test.release();
    test.expect_frame("/two#47"sv);
    test.view->run_javascript(R"JS(
        document.title = 'entries:' + [nav.entries().length, nav.entries().includes(first),
            nav.currentEntry === displayed, nav.currentEntry.index, disposed, frames[0].history.length];
    )JS"_string);
    spin_until("the surviving entries"sv, [&] { return test.view->title().starts_with("entries:"_utf16); });
    EXPECT_EQ(test.view->title(), "entries:49,false,true,48,1,50"_utf16);
}

TEST_CASE(a_parent_push_disposes_an_evicted_frame_entry_without_a_traversal)
{
    check_eviction_of_an_iframe_back_entry(EvictedBack::NoTraversal);
}

TEST_CASE(stopping_a_frame_back_after_its_target_was_evicted)
{
    check_eviction_of_an_iframe_back_entry(EvictedBack::Stop);
}

TEST_CASE(a_frame_back_returning_204_after_its_target_was_evicted)
{
    check_eviction_of_an_iframe_back_entry(EvictedBack::NoContent);
}

TEST_CASE(a_stopped_frame_cannot_go_back_to_an_evicted_visit)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.hold_traversal(-1);
    test.push(R"JS(
        const nav = frames[0].navigation;
        const first = nav.entries()[0];
        let disposed = 0;
        first.addEventListener('dispose', () => ++disposed);
        for (let i = 0; i < 55; ++i)
            history.pushState(i, '', '#' + i)
    )JS"_string);
    test.drain();
    test.view->stop_loading();
    test.wait_for_frame_traversals();
    test.expect_frame("/two"sv);
    EXPECT_EQ(test.history.get_session_history_entries(test.frame())->size(), 1u);
    test.view->run_javascript("document.title = 'back:' + [nav.canGoBack, nav.entries().length, disposed]"_string);
    spin_until("the remaining Back destinations"sv, [&] { return test.view->title().starts_with("back:"_utf16); });
    EXPECT_EQ(test.view->title(), "back:false,1,1"_utf16);
}

TEST_CASE(a_history_menu_selection_does_not_follow_a_relocated_frame_forward)
{
    FrameTraversal test;
    // Give /middle its own step so a menu selection following /two there would undo the parent push.
    test.navigate(test.url("/middle"sv));
    test.navigate(test.url("/two"sv));
    EXPECT_EQ(test.history.used_step_count(), 3u);
    auto old_step = test.history.current_step();
    test.traverse(-1);

    RefPtr<Core::Promise<Empty>> barrier;
    test.tab.append_history_queue_steps([&](auto promise) { barrier = move(promise); });
    spin_until("the queue barrier"sv, [&] { return !!barrier; });
    test.held_path = "/two"sv;
    test.view->run_javascript("history.forward(); document.title = 'queued'"_string);
    spin_until("the queued Forward"sv, [&] { return test.view->title() == "queued"_utf16; });
    test.view->traverse_the_history_to_step(old_step);
    test.push();
    barrier->resolve({});
    spin_until("the frame request"sv, [&] { return test.server.holds_a_response(); });
    test.release();

    test.expect_frame("/two"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
    EXPECT(!test.view->can_navigate_forward());
}

enum class FrameResponses {
    BothSucceed,
    NoContentFirst,
    NoContentLast,
};

static void finish_two_frame_forwards_after_parent_push(FrameResponses responses)
{
    FrameTraversal test;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer sibling_server { [&](StringView) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold };
    } };
    test.view->run_javascript("const sibling = document.createElement('iframe'); sibling.src = '/s1'; sibling.addEventListener('load', () => document.title = 'sibling', { once: true }); document.body.append(sibling)"_string);
    spin_until("the sibling"sv, [&] { return test.view->title() == "sibling"_utf16; });
    test.drain();
    test.navigate(test.url("/two"sv));
    auto second = sibling_server.url("127.0.0.1"sv, "/s2"sv);
    auto& sibling = *test.tab.children().last();
    test.view->run_javascript(MUST(String::formatted("frames[1].location = '{}'", second)));
    spin_until("the sibling visit"sv, [&] { return sibling.active_document().creation_url() == second; });
    test.drain();
    test.traverse(-2);
    test.no_content = responses != FrameResponses::BothSucceed;
    hold = true;
    test.hold_traversal(2);
    spin_until("the sibling Forward"sv, [&] { return sibling_server.holds_a_response(); });
    test.push();
    if (responses == FrameResponses::NoContentLast) {
        sibling_server.send_held_responses();
        spin_until("the sibling's result"sv, [&] { return !sibling.ongoing_navigation().has<WebView::OngoingTraversal>(); });
        test.server.send_held_responses();
    } else {
        test.server.send_held_responses();
        spin_until("the first frame's result"sv, [&] { return !test.frame().ongoing_navigation().has<WebView::OngoingTraversal>(); });
        sibling_server.send_held_responses();
    }
    test.wait_for_frame_traversals();
    test.expect_frame(test.no_content ? "/one"sv : "/two"sv);
    EXPECT_EQ(sibling.active_document().creation_url(), second);
    EXPECT_EQ(sibling.current_session_history_entry(), sibling.active_session_history_entry());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT_EQ(test.history.used_step_count(), 2u);
}

TEST_CASE(a_parent_push_keeps_both_pending_frame_forwards)
{
    finish_two_frame_forwards_after_parent_push(FrameResponses::BothSucceed);
}

TEST_CASE(a_204_during_frame_forward_does_not_discard_a_siblings_forward_after_a_push)
{
    finish_two_frame_forwards_after_parent_push(FrameResponses::NoContentFirst);
}

TEST_CASE(a_late_204_after_a_parent_push_keeps_the_activated_sibling)
{
    finish_two_frame_forwards_after_parent_push(FrameResponses::NoContentLast);
}

static void discard_frame_forward_handoff(bool push)
{
    FrameTraversal test;
    test.navigate(test.server.url("localhost"sv, "/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    if (push)
        test.push();
    test.server.send_held_responses();
    auto& frame = test.frame();
    spin_until("handoff or traversal completion"sv, [&] { return frame.is_being_handed_over() || !test.tab.is_loading_child_for_traversal(); });
    // Lose the provisional host after the switch starts but before it acknowledges activation.
    EXPECT(frame.is_being_handed_over());
    if (frame.is_being_handed_over())
        frame.discard_pending_host();
    test.drain();
    test.expect_frame("/one"sv);
    EXPECT_EQ(frame.current_session_history_entry(), frame.active_session_history_entry());
    EXPECT_EQ(test.history.current_entry().url, test.url(push ? "/page#new"sv : "/page"sv));
    EXPECT_EQ(test.view->can_navigate_forward(), !push);
    if (!push) {
        test.held_path = {};
        test.traverse(1);
        EXPECT_EQ(frame.active_document().creation_url(), test.server.url("localhost"sv, "/two"sv));
        EXPECT_EQ(frame.current_session_history_entry(), frame.active_session_history_entry());
    }
}

TEST_CASE(a_cross_site_frame_forward_replaces_the_displayed_entry_after_a_parent_push)
{
    FrameTraversal test;
    auto destination = test.server.url("localhost"sv, "/two"sv);
    test.navigate(destination);
    test.traverse(-1);
    test.hold_traversal();
    test.push();
    test.release();

    EXPECT_EQ(test.frame().active_document().creation_url(), destination);
    EXPECT_EQ(test.frame().current_session_history_entry(), test.frame().active_session_history_entry());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    test.traverse(-1);
    EXPECT_EQ(test.frame().active_document().creation_url(), destination);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
}

TEST_CASE(a_failed_frame_forward_handoff_keeps_the_displayed_entry_after_a_parent_push)
{
    discard_frame_forward_handoff(true);
}

TEST_CASE(a_failed_frame_forward_handoff_does_not_commit_the_target)
{
    discard_frame_forward_handoff(false);
}

TEST_CASE(stopping_an_inflight_handoff_still_recovers_a_lost_target)
{
    FrameTraversal test;
    test.navigate(test.server.url("localhost"sv, "/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.server.send_held_responses();
    spin_until("the frame handoff"sv, [&] { return test.frame().is_being_handed_over(); });
    test.view->stop_loading();
    test.frame().discard_pending_host();
    test.wait_for_frame_traversals();
    EXPECT_EQ(test.frame().active_document().creation_url(), URL::about_error());
    EXPECT(!test.frame().is_being_handed_over());
    test.expect_frame("/one"sv);
    test.navigate(test.url("/retry"sv));
    spin_until("the navigation after recovery"sv, [&] { return test.frame().active_document().creation_url() == test.url("/retry"sv); });
    test.drain();
    test.expect_frame("/retry"sv);
}

TEST_CASE(removing_a_frame_during_handoff_does_not_recover_the_removed_document)
{
    FrameTraversal test;
    test.navigate(test.server.url("localhost"sv, "/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.server.send_held_responses();
    spin_until("the frame handoff"sv, [&] { return test.frame().is_being_handed_over(); });
    test.view->run_javascript("document.querySelector('iframe').remove(); document.title = 'removed'"_string);
    spin_until("the removed frame"sv, [&] { return test.tab.children().is_empty(); });
    test.wait_for_frame_traversals();
    EXPECT(!test.view->is_loading());
    test.push();
    test.drain();
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
}

TEST_CASE(a_frame_forward_prunes_only_unreachable_grandchild_visits_after_a_push)
{
    FrameTraversal test { "/one"sv };
    test.view->run_javascript("frames[0].history.pushState(null, '', '#x'); document.title = 'shared'"_string);
    spin_until("the shared document"sv, [&] { return test.view->title() == "shared"_utf16; });
    test.drain();
    test.view->run_javascript("frames[0][0].location = '/c2'"_string);
    spin_until("the grandchild visit"sv, [&] { return test.history.current_used_step_index() == 2; });
    test.drain();
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.push();
    test.release();

    // /one retains /c1. The visit to /c2 under /one#x loses its only reachable step.
    test.expect_frame("/two"sv);
    EXPECT(!WebView::validate_snapshot_is_restorable(test.history.entries(), test.history.used_steps(), test.history.current_used_step_index()).is_error());
    EXPECT_EQ(test.history.used_step_count(), 3u);
    test.traverse(-1);
    test.expect_frame("/two"sv);
    test.traverse(-1);
    test.expect_frame("/one"sv);
    if (test.frame().active_document().creation_url() == test.url("/one"sv))
        EXPECT(wait_for_stop_result([&] { return !test.frame().children().is_empty() && test.frame().children().first()->active_document().creation_url() == test.url("/c1"sv); }));
    test.traverse(1);
    test.expect_frame("/two"sv);
}

TEST_CASE(a_grandchild_push_during_frame_forward_does_not_leave_an_unreachable_step)
{
    FrameTraversal test { "/one"sv };
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    spin_until("the restored grandchild"sv, [&] { return !test.frame().children().is_empty() && test.frame().children().first()->active_document().creation_url() == test.url("/c1"sv); });
    test.drain();
    test.hold_traversal();
    test.push("frames[0][0].history.pushState(null, '', '#child')"_string);
    test.release();

    test.expect_frame("/two"sv);
    EXPECT(!WebView::validate_snapshot_is_restorable(test.history.entries(), test.history.used_steps(), test.history.current_used_step_index()).is_error());
    EXPECT_EQ(test.history.current_step(), test.history.used_steps().last());
}

TEST_CASE(a_frame_forward_after_a_parent_push_does_not_revive_nested_forward_history)
{
    FrameTraversal test { "/two"sv };
    test.navigate(test.url("/two"sv));
    spin_until("the initial grandchild"sv, [&] { return !test.frame().children().is_empty() && test.frame().children().first()->active_document().creation_url() == test.url("/c1"sv); });
    test.view->run_javascript("frames[0][0].location = '/c2'"_string);
    spin_until("the second grandchild entry"sv, [&] { return test.history.current_used_step_index() == 2; });
    test.drain();
    test.traverse(-2);
    test.hold_traversal(2);
    test.push();
    test.release();
    test.expect_frame("/two"sv);
    EXPECT_EQ(test.history.used_step_count(), 2u);
    EXPECT(!test.view->can_navigate_forward());
    EXPECT(!WebView::validate_snapshot_is_restorable(test.history.entries(), test.history.used_steps(), test.history.current_used_step_index()).is_error());
    if (test.frame().active_document().creation_url() == test.url("/two"sv))
        EXPECT(wait_for_stop_result([&] { return !test.frame().children().is_empty() && test.frame().children().first()->active_document().creation_url() == test.url("/c1"sv); }));
}

TEST_CASE(a_failed_handoff_releases_the_previous_remote_frame_host)
{
    FrameTraversal test;
    auto remote = test.server.url("localhost"sv, "/remote"sv);
    test.navigate(remote);
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    EXPECT_EQ(test.frame().active_document().creation_url(), remote);
    EXPECT(test.frame().has_remote_host());
    if (!test.frame().has_remote_host())
        return;
    NonnullRefPtr previous_host = test.frame().remote_host();

    test.hold_traversal();
    test.server.send_held_responses();
    spin_until("the handoff back to the parent's process"sv, [&] { return test.frame().is_being_handed_over(); });
    test.frame().discard_pending_host();
    test.drain();

    EXPECT_EQ(test.frame().active_session_history_entry()->url, remote);
    EXPECT_EQ(test.frame().current_session_history_entry(), test.frame().active_session_history_entry());
    EXPECT(!previous_host->is_open());

    // Do not leave an orphaned page referring to the tab when the assertion fails.
    if (previous_host->is_open())
        test.tab.release_page_if_unused(previous_host);
}

TEST_CASE(losing_a_frame_target_before_handoff_allows_a_forward_retry)
{
    FrameTraversal test;
    auto destination = test.server.url("localhost"sv, "/two"sv);
    test.navigate(destination);
    test.traverse(-1);
    auto& frame = test.frame();
    auto old_document = frame.active_document().id();
    test.hold_traversal();
    test.server.send_held_responses();
    spin_until("the provisional frame host"sv, [&] {
        bool pending = false;
        frame.for_each_pending_host([&](auto&) { pending = true; });
        return pending;
    });
    EXPECT(!frame.is_being_handed_over());
    frame.discard_pending_host();
    test.drain();

    EXPECT_EQ(frame.active_document().id(), old_document);
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_used_step_index(), 0u);
    EXPECT(test.view->can_navigate_forward());
    test.held_path = {};
    test.traverse(1);
    EXPECT_EQ(frame.active_document().creation_url(), destination);
    EXPECT_EQ(frame.current_session_history_entry(), frame.active_session_history_entry());
}

TEST_CASE(back_after_a_failed_frame_handoff_keeps_the_frame_usable)
{
    FrameTraversal test;
    test.navigate(test.server.url("localhost"sv, "/two"sv));
    test.traverse(-1);
    test.view->run_javascript("document.title = 'before:' + document.querySelector('iframe').contentDocument?.location.pathname"_string);
    spin_until("the original same-origin frame"sv, [&] { return test.view->title() == "before:/one"_utf16; });
    test.hold_traversal();
    test.push();
    test.server.send_held_responses();
    spin_until("the cross-site frame handoff"sv, [&] { return test.frame().is_being_handed_over(); });
    test.frame().discard_pending_host();
    test.drain();

    // Back only undoes the parent's push. The lost document cannot be restored by resending its request.
    test.traverse(-1);
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    EXPECT_EQ(test.frame().active_document().creation_url(), URL::about_error());
    EXPECT(test.frame().active_document().origin().is_opaque());
    test.view->run_javascript("document.title = 'opaque:' + (document.querySelector('iframe').contentDocument === null)"_string);
    spin_until("the parent's view of the error document"sv, [&] { return test.view->title().starts_with("opaque:"_utf16); });
    EXPECT_EQ(test.view->title(), "opaque:true"_utf16);
    test.navigate(test.url("/retry"sv));
    test.expect_frame("/retry"sv);
    test.view->run_javascript("document.title = 'frame:' + frames[0].document.location.pathname"_string);
    EXPECT(wait_for_stop_result([&] { return test.view->title() == "frame:/retry"_utf16; }));
}

static void check_failed_handoff_after_post(bool push_alias)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA unsigned submissions = 0;
    IGNORE_USE_IN_ESCAPING_LAMBDA unsigned alias_requests = 0;
    Test::PageServer form_server { [&](StringView path, StringView request) {
        if (path == "/alias"sv)
            ++alias_requests;
        if (request.starts_with("POST "sv))
            ++submissions;
        return Test::PageResponse { .body = push_alias && path == "/result"sv ? "<!DOCTYPE html><script>history.pushState(null, '', '/alias')</script>"sv : "<!DOCTYPE html>Submitted"sv };
    } };
    FrameTraversal test;
    auto result = form_server.url("localhost"sv, "/result"sv);
    test.view->run_javascript(MUST(String::formatted(R"JS(
        const form = frames[0].document.createElement('form');
        form.method = 'POST';
        form.action = '{}';
        form.innerHTML = '<input name="name" value="ladybird">';
        frames[0].document.body.append(form);
        document.querySelector('iframe').onload = () => document.title = 'submitted';
        form.submit();
    )JS",
        result)));
    spin_until("the form result"sv, [&] { return test.view->title() == "submitted"_utf16; });
    test.drain();
    EXPECT_EQ(submissions, 1u);
    EXPECT_EQ(test.frame().active_document().creation_url(), result);

    auto old_entry = test.frame().active_session_history_entry();
    EXPECT_EQ(old_entry->url, push_alias ? form_server.url("localhost"sv, "/alias"sv) : result);
    auto identity = old_entry->identity();
    auto key = old_entry->navigation_api_key;
    test.hold_traversal(push_alias ? -2 : -1);
    test.server.send_held_responses();
    spin_until("the handoff back to the parent's process"sv, [&] { return test.frame().is_being_handed_over(); });
    test.frame().discard_pending_host();
    spin_until("the end of the failed handoff"sv, [&] { return !test.frame().is_being_handed_over(); });
    test.drain();
    EXPECT_EQ(test.history.current_used_step_index(), push_alias ? 2u : 1u);
    EXPECT_EQ(test.frame().active_document().creation_url(), URL::about_error());
    if (push_alias) {
        test.traverse(-1);
        EXPECT_EQ(test.frame().active_session_history_entry()->url, result);
        test.traverse(1);
        EXPECT_EQ(test.frame().active_session_history_entry()->url, form_server.url("localhost"sv, "/alias"sv));
        EXPECT(test.frame().active_document().origin().is_opaque());
    }
    EXPECT(test.frame().active_session_history_entry()->identity() == identity);
    EXPECT_EQ(test.frame().active_session_history_entry()->navigation_api_key, key);
    EXPECT_EQ(submissions, 1u);
    EXPECT_EQ(alias_requests, 0u);
}

TEST_CASE(a_failed_frame_handoff_does_not_repeat_a_form_submission)
{
    check_failed_handoff_after_post(false);
}

TEST_CASE(back_and_forward_after_a_failed_handoff_do_not_resubmit_a_pushed_post_entry)
{
    check_failed_handoff_after_post(true);
}

static void start_frame_handoff(FrameTraversal& test)
{
    test.navigate(test.server.url("localhost"sv, "/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.server.send_held_responses();
    spin_until("the cross-site frame handoff"sv, [&] { return test.frame().is_being_handed_over(); });
}

TEST_CASE(stop_during_a_failed_handoff_does_not_start_a_recovery_request)
{
    FrameTraversal test;
    start_frame_handoff(test);
    auto requests = test.first_frame_requests;
    test.view->stop_loading();
    test.frame().discard_pending_host();
    test.wait_for_frame_traversals();
    EXPECT_EQ(test.first_frame_requests, requests);
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.frame().active_document().creation_url(), URL::about_error());
}

TEST_CASE(a_navigation_waiting_for_a_failed_frame_handoff_wins)
{
    FrameTraversal test;
    start_frame_handoff(test);
    auto requests = test.first_frame_requests;
    auto destination = test.url("/new"sv);
    test.frame().navigate(destination);
    test.frame().discard_pending_host();
    EXPECT(wait_for_stop_result([&] { return test.frame().active_document().creation_url() == destination; }));
    test.wait_for_frame_traversals();
    EXPECT_EQ(test.first_frame_requests, requests);
    test.expect_frame("/new"sv);
}

TEST_CASE(a_waiting_navigation_returning_204_still_recovers_a_failed_handoff)
{
    Test::PageServer replacement { [](StringView) {
        return Test::PageResponse { .status = "204 No Content"sv, .hold = true };
    } };
    FrameTraversal test;
    start_frame_handoff(test);
    auto requests = test.first_frame_requests;
    auto entry = test.frame().active_session_history_entry();

    // Let the waiting navigation start while an earlier history operation delays the recovery.
    RefPtr<Core::Promise<Empty>> barrier;
    test.tab.append_history_queue_steps([&](auto promise) { barrier = move(promise); });
    test.frame().navigate(replacement.url("127.0.0.1"sv, "/empty"sv));
    test.frame().discard_pending_host();
    spin_until("the earlier queue item"sv, [&] { return !!barrier; });
    spin_until("the waiting navigation"sv, [&] { return replacement.holds_a_response(); });
    barrier->resolve({});
    test.drain();
    replacement.send_held_responses();
    spin_until("the 204 finalization"sv, [&] { return !test.frame().ongoing_navigation_id().has_value(); });
    test.wait_for_frame_traversals();

    EXPECT(test.frame().active_document().host());
    EXPECT_EQ(test.frame().active_document().creation_url(), URL::about_error());
    EXPECT(test.frame().active_document().origin().is_opaque());
    EXPECT_EQ(test.frame().active_session_history_entry(), entry);
    EXPECT_EQ(test.first_frame_requests, requests);
}

static void check_stop_cancels_child_handoff_waiter(bool fail_handoff)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA unsigned requests = 0;
    Test::PageServer replacement { [&](StringView) {
        ++requests;
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv };
    } };
    FrameTraversal test;
    start_frame_handoff(test);
    test.frame().navigate(replacement.url("127.0.0.1"sv, "/new"sv));
    test.view->stop_loading();
    if (fail_handoff)
        test.frame().discard_pending_host();
    spin_until("the child handoff ending"sv, [&] { return !test.frame().is_being_handed_over(); });
    spin_until("the end of any resumed navigation"sv, [&] { return !test.frame().ongoing_navigation_id().has_value(); });
    test.wait_for_frame_traversals();
    EXPECT_EQ(requests, 0u);
    EXPECT_EQ(test.frame().active_document().creation_url(), fail_handoff ? URL::about_error() : test.server.url("localhost"sv, "/two"sv));
}

TEST_CASE(stop_cancels_a_navigation_waiting_for_a_child_handoff)
{
    check_stop_cancels_child_handoff_waiter(false);
}

TEST_CASE(stop_cancels_a_navigation_waiting_for_a_failed_child_handoff)
{
    check_stop_cancels_child_handoff_waiter(true);
}

TEST_CASE(a_failed_handoff_does_not_leave_an_unreachable_grandchild_step)
{
    FrameTraversal test { "/one"sv };
    test.view->run_javascript("frames[0][0].location = '/c2'"_string);
    spin_until("the grandchild-only step"sv, [&] { return test.history.current_used_step_index() == 1; });
    test.drain();
    test.navigate(test.server.url("localhost"sv, "/two"sv));
    test.traverse(-1);
    spin_until("the restored grandchild"sv, [&] { return !test.frame().children().is_empty() && test.frame().children().first()->active_document().creation_url() == test.url("/c2"sv); });
    test.drain();
    test.hold_traversal();
    test.push();
    test.server.send_held_responses();
    spin_until("the cross-site frame handoff"sv, [&] { return test.frame().is_being_handed_over(); });
    test.frame().discard_pending_host();
    test.wait_for_frame_traversals();
    EXPECT(test.frame().children().is_empty());
    EXPECT_EQ(test.history.used_step_count(), 2u);
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    test.traverse(-1);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    EXPECT(!test.view->can_navigate_back());
}

enum class RecoveryInterruption {
    Back,
    Stop,
};

static void check_interruption_of_frame_recovery(RecoveryInterruption interruption)
{
    FrameTraversal test;
    test.navigate(test.server.url("localhost"sv, "/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.push();
    test.held_path = "/one"sv;
    test.server.send_held_responses();
    spin_until("the cross-site frame handoff"sv, [&] { return test.frame().is_being_handed_over(); });
    test.frame().discard_pending_host();
    spin_until("the end of the failed handoff"sv, [&] { return !test.frame().is_being_handed_over(); });

    // Recovery may keep the original document without making another request.
    auto drained = Core::Promise<Empty>::construct();
    test.tab.append_history_queue_steps([drained](auto done) {
        drained->resolve({});
        done->resolve({});
    });
    spin_until("recovery or an idle queue"sv, [&] { return test.server.holds_a_response() || drained->is_resolved(); });
    if (interruption == RecoveryInterruption::Back) {
        test.view->traverse_the_history_by_delta(-1);
        EXPECT(wait_for_stop_result([&] { return test.history.current_entry().url == test.url("/page"sv); }));
    } else {
        test.view->stop_loading();
        EXPECT(wait_for_stop_result([&] { return drained->is_resolved() && test.server.held_requests_were_cancelled(); }));
        EXPECT(test.server.held_requests_were_cancelled());
    }
    test.release();
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url(interruption == RecoveryInterruption::Back ? "/page"sv : "/page#new"sv));
}

TEST_CASE(back_can_undo_a_push_while_a_failed_frame_handoff_recovers)
{
    check_interruption_of_frame_recovery(RecoveryInterruption::Back);
}

TEST_CASE(stop_cancels_the_recovery_of_a_failed_frame_handoff)
{
    check_interruption_of_frame_recovery(RecoveryInterruption::Stop);
}

TEST_CASE(a_204_during_frame_back_keeps_the_parent_push_index)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.no_content = true;
    test.hold_traversal(-1);
    test.push();
    test.release();

    test.expect_frame("/two"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
    // pushState derives length synchronously from the index that WebContent received.
    test.view->run_javascript("history.pushState(null, '', '#again'); document.title = 'length:' + history.length"_string);
    spin_until("the length immediately after the second push"sv, [&] { return test.view->title().starts_with("length:"_utf16); });
    EXPECT_EQ(test.view->title(), "length:4"_utf16);
    test.drain();
    EXPECT_EQ(test.history.used_step_count(), 4u);
}

enum class FrameForwardFailure {
    Stop,
    NoContent,
};

static void check_frame_history_after_pruned_forward(FrameForwardFailure failure)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.navigate(test.url("/three"sv));
    test.traverse(-2);
    test.no_content = failure == FrameForwardFailure::NoContent;
    test.hold_traversal();
    test.push();
    test.drain();
    EXPECT(test.server.holds_a_response());
    if (failure == FrameForwardFailure::Stop) {
        test.view->stop_loading();
        EXPECT(wait_for_stop_result([&] { return test.server.held_requests_were_cancelled(); }));
    } else {
        test.release();
    }
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.used_step_count(), 2u);
    EXPECT_EQ(test.history.current_used_step_index(), 1u);

    // The synchronous length after a push also exposes the frame's previous history index.
    test.view->run_javascript(R"JS(
        const child = frames[0].history;
        const before = child.length;
        child.pushState(null, '', '#child');
        document.title = 'lengths:' + [history.length, before, child.length];
    )JS"_string);
    spin_until("the frame's history lengths"sv, [&] { return test.view->title().starts_with("lengths:"_utf16); });
    EXPECT_EQ(test.view->title(), "lengths:2,2,3"_utf16);
    test.drain();
    EXPECT_EQ(test.history.used_step_count(), 3u);
}

TEST_CASE(a_stopped_pruned_forward_updates_the_frames_history_length_and_index)
{
    check_frame_history_after_pruned_forward(FrameForwardFailure::Stop);
}

TEST_CASE(a_pruned_forward_with_no_content_updates_the_frames_history_length_and_index)
{
    check_frame_history_after_pruned_forward(FrameForwardFailure::NoContent);
}

static void check_disposal_after_parent_push(FrameForwardFailure failure)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    if (failure == FrameForwardFailure::NoContent)
        test.navigate(test.url("/three"sv));
    test.traverse(failure == FrameForwardFailure::Stop ? -1 : -2);
    test.view->run_javascript(R"JS(
        const nav = frames[0].navigation;
        const removed = [];
        for (const entry of nav.entries()) {
            const path = new URL(entry.url).pathname;
            entry.addEventListener('dispose', () => removed.push(path));
        }
        document.title = 'watching:' + nav.entries().length;
    )JS"_string);
    spin_until("the disposal listeners"sv, [&] { return test.view->title().starts_with("watching:"_utf16); });
    EXPECT_EQ(test.view->title(), failure == FrameForwardFailure::Stop ? "watching:2"_utf16 : "watching:3"_utf16);
    test.no_content = failure == FrameForwardFailure::NoContent;
    test.hold_traversal();
    test.push();
    if (failure == FrameForwardFailure::Stop) {
        test.view->stop_loading();
        test.drain();
    }
    test.release();
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT(!test.view->can_navigate_forward());

    test.view->run_javascript(R"JS(
        document.title = 'entries:' + nav.entries().map(e => new URL(e.url).pathname)
            + ';forward:' + nav.canGoForward + ';disposed:' + removed.sort();
    )JS"_string);
    spin_until("the surviving frame entries"sv, [&] { return test.view->title().starts_with("entries:"_utf16); });
    EXPECT_EQ(test.view->title(), failure == FrameForwardFailure::Stop ? "entries:/one;forward:false;disposed:/two"_utf16 : "entries:/one;forward:false;disposed:/three,/two"_utf16);
}

TEST_CASE(a_parent_push_disposes_the_stopped_frame_forward)
{
    check_disposal_after_parent_push(FrameForwardFailure::Stop);
}

TEST_CASE(a_parent_push_disposes_the_entire_forward_history_after_a_204)
{
    check_disposal_after_parent_push(FrameForwardFailure::NoContent);
}

namespace {

struct PendingSiblingForwards : FrameTraversal {
    bool hold_sibling { false };
    bool sibling_has_child { false };
    Test::PageServer sibling_server { [this](StringView path) {
        return Test::PageResponse {
            .body = path == "/s2"sv && sibling_has_child
                ? "<iframe src=/child></iframe><script>onmessage = event => frames[0].postMessage(event.data, '*')</script>"sv
                : path == "/child"sv && sibling_has_child
                ? "<script>onmessage = event => { if (typeof event.data === 'number') { for (let i = 0; i < event.data; ++i) history.pushState(null, '', '#visit-' + i); top.postMessage('visits', '*') } else { history.pushState(null, '', '#child-pushed'); top.postMessage('child pushed', '*') } }</script>"sv
                : R"(<script>onmessage = () => parent.postMessage(history.length, '*')</script>)"sv,
            .hold = hold_sibling
        };
    } };

    explicit PendingSiblingForwards(StringView with_grandchild = {}, bool remote_initial = false)
        : FrameTraversal(with_grandchild)
    {
        auto initial_url = remote_initial ? sibling_server.url("127.0.0.1"sv, "/s1"sv) : url("/s1"sv);
        view->run_javascript(MUST(String::formatted(R"JS(
            const sibling = document.createElement('iframe');
            sibling.src = '{}';
            sibling.addEventListener('load', () => document.title = 'sibling', {{ once: true }});
            document.body.append(sibling);
        )JS",
            initial_url)));
        spin_until("the second frame"sv, [&] { return view->title() == "sibling"_utf16; });
        drain();
    }

    WebView::CanonicalNavigable& sibling() { return *tab.children().last(); }
    URL::URL sibling_url() { return sibling_server.url("127.0.0.1"sv, "/s2"sv); }

    void visit_both_and_go_back(StringView host = "127.0.0.1"sv)
    {
        view->run_javascript(MUST(String::formatted(R"JS(
            sibling.addEventListener('load', () => document.title = 'second visit', {{ once: true }});
            sibling.src = '{}';
        )JS",
            sibling_url())));
        spin_until("the second frame's visit"sv, [&] { return view->title() == "second visit"_utf16; });
        drain();
        navigate(server.url(host, "/two"sv));
        EXPECT_EQ(history.used_step_count(), 4u);
        traverse(-2);
        EXPECT_EQ(history.current_used_step_index(), 1u);
    }

    void start_forward_and_push()
    {
        hold_sibling = true;
        hold_traversal(2);
        spin_until("both pending Forward requests"sv, [&] { return sibling_server.holds_a_response(); });
        push();
    }

    void activate_first_frame()
    {
        server.send_held_responses();
        spin_until("the first frame activating"sv, [&] { return frame().active_document().creation_url() == url("/two"sv); });
    }
};

}

TEST_CASE(a_sibling_can_commit_while_a_frame_back_is_still_fetching)
{
    PendingSiblingForwards test;
    test.navigate(test.url("/two"sv));
    test.held_path = "/one"sv;
    test.view->run_javascript("history.back()"_string);
    spin_until("the pending Back"sv, [&] { return test.server.holds_a_response(); });
    EXPECT(test.frame().has_outstanding_history_load());
    test.view->run_javascript("sibling.onload = () => document.title = 'loaded'; sibling.src = '/s2'"_string);
    EXPECT(wait_for_stop_result([&] { return test.view->title() == "loaded"_utf16; }));
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.url("/s2"sv));
    EXPECT(test.server.holds_a_response());
    test.release();
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_used_step_index(), 0u);
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.url("/s2"sv));
}

TEST_CASE(a_child_can_push_after_its_sibling_commits_during_a_slow_back)
{
    PendingSiblingForwards test;
    test.sibling_has_child = true;
    test.navigate(test.url("/two"sv));
    test.held_path = "/one"sv;
    test.view->run_javascript("history.back()"_string);
    spin_until("the pending Back"sv, [&] { return test.server.holds_a_response(); });
    test.view->run_javascript(MUST(String::formatted("sibling.onload = () => document.title = 'loaded'; sibling.src = '{}'", test.sibling_url())));
    spin_until("the sibling and its child"sv, [&] { return test.view->title() == "loaded"_utf16 && !test.sibling().children().is_empty(); });
    test.release();
    EXPECT_EQ(test.history.current_used_step_index(), 0u);
    test.view->run_javascript("onmessage = event => { if (event.data === 'child pushed') document.title = 'pushed' }; sibling.contentWindow.postMessage('push child', '*')"_string);
    spin_until("the child push"sv, [&] { return test.view->title() == "pushed"_utf16; });
    test.drain();
    EXPECT_EQ(test.sibling().children().first()->active_session_history_entry()->url, test.sibling_server.url("127.0.0.1"sv, "/child#child-pushed"sv));
}

static void check_two_frame_back_after_history_limit_trims_one_target(bool release_first_frame_first)
{
    PendingSiblingForwards test { {}, true };
    test.navigate(test.url("/two"sv));
    test.sibling_has_child = true;
    test.view->run_javascript(MUST(String::formatted("sibling.onload = () => document.title = 'second'; sibling.src = '{}'", test.sibling_url())));
    spin_until("the sibling's second visit"sv, [&] { return test.view->title() == "second"_utf16; });
    test.drain();
    auto pushes = 49 - test.history.current_used_step_index();
    test.view->run_javascript(MUST(String::formatted("onmessage = event => {{ if (event.data === 'visits') document.title = 'visits' }}; sibling.contentWindow.postMessage({}, '*')", pushes)));
    spin_until("the added visits"sv, [&] { return test.view->title() == "visits"_utf16; });
    test.drain();
    EXPECT_EQ(test.history.current_used_step_index(), 49u);
    test.held_path = "/one"sv;
    test.hold_sibling = true;
    test.view->traverse_the_history_by_delta(-static_cast<int>(test.history.current_used_step_index()));
    spin_until("both pending Back responses"sv, [&] { return test.server.holds_a_response() && test.sibling_server.holds_a_response(); });
    test.push();
    spin_until("the branch and trim"sv, [&] { return test.history.current_entry().url == test.url("/page#new"sv); });
    EXPECT_EQ(test.history.used_step_count(), 50u);
    if (release_first_frame_first) {
        test.server.send_held_responses();
        EXPECT(wait_for_stop_result([&] { return test.frame().active_document().creation_url() == test.url("/one"sv); }));
        test.sibling_server.send_held_responses();
    } else {
        test.sibling_server.send_held_responses();
        EXPECT(wait_for_stop_result([&] { return test.sibling().active_document().creation_url() == test.sibling_server.url("127.0.0.1"sv, "/s1"sv); }));
        test.server.send_held_responses();
    }
    test.wait_for_frame_traversals();
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.sibling_server.url("127.0.0.1"sv, "/s1"sv));
}

TEST_CASE(a_sibling_target_survives_history_limit_when_the_other_response_finishes_first)
{
    check_two_frame_back_after_history_limit_trims_one_target(true);
}

TEST_CASE(a_sibling_target_survives_history_limit_when_its_response_finishes_first)
{
    check_two_frame_back_after_history_limit_trims_one_target(false);
}

TEST_CASE(a_frame_reload_keeps_a_parent_push_while_fetching)
{
    FrameTraversal test;
    test.held_path = "/one"sv;
    test.view->run_javascript("frames[0].location.reload()"_string);
    spin_until("the pending frame reload"sv, [&] { return test.server.holds_a_response(); });
    test.push();
    spin_until("the new history position"sv, [&] { return test.history.current_used_step_index() == 1u; });
    test.release();
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
}

TEST_CASE(back_during_a_top_level_reload_uses_the_joint_history_step)
{
    TestFixture fixture { "TestBackDuringReload"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold_reload = false;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path == "/page"sv ? "<iframe src=/one></iframe>"sv : "<!DOCTYPE html>"sv,
            .hold = hold_reload && path == "/page"sv };
    } };
    auto view = fixture.create_view();
    load_page(*view, server.url("127.0.0.1"sv, "/page"sv));
    view->run_javascript("frames[0].location = '/two'"_string);
    EXPECT(wait_for_stop_result([&] { return view->traversable().session_history().current_used_step_index() == 1u; }));
    hold_reload = true;
    view->reload();
    spin_until("the pending reload"sv, [&] { return server.holds_a_response(); });
    view->traverse_the_history_by_delta(-1);
    EXPECT(wait_for_stop_result([&] { return server.held_requests_were_cancelled() && view->traversable().session_history().current_used_step_index() == 0u; }));
    server.drop_held_responses();
}

TEST_CASE(consecutive_back_presses_survive_cleanup_of_the_previous_load)
{
    TestFixture fixture { "TestConsecutiveBackAfterCleanup"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && (path == "/b"sv || path == "/c"sv) };
    } };
    auto view = fixture.create_view();
    auto first = server.url("127.0.0.1"sv, "/a"sv);
    load_page(*view, first);
    load_page(*view, server.url("127.0.0.1"sv, "/b"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/c"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/d"sv));
    hold = true;
    view->traverse_the_history_by_delta(-1);
    spin_until("the first pending Back"sv, [&] { return server.holds_a_response(); });
    view->traverse_the_history_by_delta(-1);
    view->traverse_the_history_by_delta(-1);
    EXPECT(wait_for_stop_result([&] { return view->url() == first && server.held_requests_were_cancelled(); }));
    server.drop_held_responses();
}

TEST_CASE(stop_drops_a_second_queued_script_back)
{
    TestFixture fixture { "TestQueuedScriptBack"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && path == "/middle"sv };
    } };
    auto view = fixture.create_view();
    load_page(*view, server.url("127.0.0.1"sv, "/first"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/middle"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/last"sv));
    hold = true;
    view->run_javascript("history.back(); history.back()"_string);
    spin_until("the first script Back"sv, [&] { return server.holds_a_response(); });
    view->stop_loading();
    bool drained = false;
    view->traversable().append_history_queue_steps([&](auto promise) {
        drained = true;
        promise->resolve({});
    });
    EXPECT(wait_for_stop_result([&] { return drained && server.held_requests_were_cancelled(); }));
    server.drop_held_responses();
}

TEST_CASE(browser_back_drops_a_second_queued_script_back)
{
    TestFixture fixture { "TestQueuedScriptBackThenBrowserBack"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && path == "/middle"sv };
    } };
    auto view = fixture.create_view();
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    load_page(*view, first);
    load_page(*view, server.url("127.0.0.1"sv, "/middle"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/last"sv));
    hold = true;
    view->run_javascript("history.back(); history.back()"_string);
    spin_until("the first script Back"sv, [&] { return server.holds_a_response(); });
    view->traverse_the_history_by_delta(-1);
    EXPECT(wait_for_stop_result([&] { return view->url() == first && server.held_requests_were_cancelled(); }));
    server.drop_held_responses();
}

TEST_CASE(accepted_close_drops_a_second_queued_script_back)
{
    TestFixture fixture { "TestQueuedScriptBackThenClose"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && path == "/middle"sv };
    } };
    auto view = fixture.create_view();
    load_page(*view, server.url("127.0.0.1"sv, "/first"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/middle"sv));
    load_page(*view, server.url("127.0.0.1"sv, "/last"sv));
    hold = true;
    view->run_javascript("history.back(); history.back()"_string);
    spin_until("the first script Back"sv, [&] { return server.holds_a_response(); });
    bool closed = false;
    view->on_close = [&] { closed = true; };
    view->request_close();
    EXPECT(wait_for_stop_result([&] { return closed && server.held_requests_were_cancelled(); }));
    server.drop_held_responses();
}

static void check_browser_control_during_script_history_commit(bool stop, bool only_updates)
{
    FrameTraversal test;
    if (!only_updates) {
        test.push("history.pushState(null, '', '#one'); history.pushState(null, '', '#two')"_string);
        test.drain();
    }
    auto operation_id = test.fixture.application().allocate_ui_process_cross_process_id();
    auto check_id = test.fixture.application().allocate_ui_process_cross_process_id();
    auto target_step = only_updates ? test.history.current_step() : test.history.used_steps()[1];
    test.tab.pause_traversal_for_testing({ .check_id = check_id, .page = &test.view->page(), .target_step = target_step });
    test.tab.enqueue_history_operation(operation_id, Web::ResumeTraverseHistoryOperationParameters { .check_id = check_id }, test.view->page());
    spin_until("the script traversal's commit"sv, [&] {
        auto* run = test.tab.history_step_for_testing(operation_id);
        if (!run)
            return false;
        if (only_updates)
            return run->changing_navigables().is_empty();
        auto* job = run->changing_navigable(test.tab.id());
        return job && job->switch_in_flight.has_value();
    });

    if (stop)
        test.view->stop_loading();
    else
        test.view->traverse_the_history_by_delta(-1);
    EXPECT(test.tab.history_step_for_testing(operation_id));
    test.drain();
    EXPECT(!test.tab.history_step_for_testing(operation_id));
    EXPECT_EQ(test.history.current_used_step_index(), stop && !only_updates ? 1u : 0u);
    EXPECT_EQ(test.tab.active_session_history_entry(), test.tab.current_session_history_entry());
    test.view->run_javascript("document.title = 'displayed:' + location.hash"_string);
    spin_until("the displayed URL"sv, [&] { return test.view->title().starts_with("displayed:"_utf16); });
    EXPECT_EQ(test.view->title(), stop && !only_updates ? "displayed:#one"_utf16 : "displayed:"_utf16);
}

TEST_CASE(browser_back_waits_for_a_script_activation_already_dispatched)
{
    check_browser_control_during_script_history_commit(false, false);
}

TEST_CASE(stop_waits_for_a_script_activation_already_dispatched)
{
    check_browser_control_during_script_history_commit(true, false);
}

TEST_CASE(stop_waits_for_script_history_length_updates_already_dispatched)
{
    check_browser_control_during_script_history_commit(true, true);
}

TEST_CASE(a_reload_dropped_by_net_zero_browser_presses_clears_loading)
{
    FrameTraversal test;
    test.push();
    test.drain();
    RefPtr<Core::Promise<Empty>> held_queue;
    test.tab.append_history_queue_steps([&](auto promise) { held_queue = move(promise); });
    spin_until("the held history queue"sv, [&] { return held_queue; });
    test.view->reload();
    EXPECT(test.view->is_loading());
    test.view->traverse_the_history_by_delta(-1);
    test.view->traverse_the_history_by_delta(1);
    held_queue->resolve({});
    test.drain();
    EXPECT(!test.view->is_loading());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT_EQ(test.history.used_step_count(), 2u);
}

TEST_CASE(toolbar_presses_do_not_combine_across_a_waiting_webdriver_command)
{
    FrameTraversal test;
    test.push("history.pushState(null, '', '#one'); history.pushState(null, '', '#two'); history.pushState(null, '', '#three')"_string);
    test.drain();
    RefPtr<Core::Promise<Empty>> held_queue;
    test.tab.append_history_queue_steps([&](auto promise) { held_queue = move(promise); });
    spin_until("the held history queue"sv, [&] { return held_queue; });
    unsigned toolbar_ready = 0;
    unsigned webdriver_ready = 0;
    unsigned webdriver_completed = 0;
    test.tab.traverse_the_history_by_delta(-1, [&] { ++toolbar_ready; });
    test.view->traverse_the_history_for_webdriver(
        [&] {
            EXPECT_EQ(test.history.current_used_step_index(), 2u);
            return test.history.step_at_delta(-1);
        },
        [&] { ++webdriver_ready; },
        [&](bool applied) {
            EXPECT(applied);
            ++webdriver_completed;
        });
    test.tab.traverse_the_history_by_delta(-1, [&] { ++toolbar_ready; });
    held_queue->resolve({});
    test.drain();
    EXPECT_EQ(test.history.current_used_step_index(), 0u);
    EXPECT_EQ(toolbar_ready, 2u);
    EXPECT_EQ(webdriver_ready, 1u);
    EXPECT_EQ(webdriver_completed, 1u);
}

TEST_CASE(stop_drops_waiting_toolbar_and_webdriver_traversals_once)
{
    FrameTraversal test;
    test.push("history.pushState(null, '', '#one'); history.pushState(null, '', '#two')"_string);
    test.drain();
    RefPtr<Core::Promise<Empty>> held_queue;
    test.tab.append_history_queue_steps([&](auto promise) { held_queue = move(promise); });
    spin_until("the held history queue"sv, [&] { return held_queue; });
    unsigned ready = 0;
    unsigned completed = 0;
    unsigned selections = 0;
    test.tab.traverse_the_history_by_delta(-1, [&] { ++ready; });
    test.view->traverse_the_history_for_webdriver(
        [&] {
            ++selections;
            return test.history.step_at_delta(-1);
        },
        [&] { ++ready; },
        [&](bool applied) {
            EXPECT(!applied);
            ++completed;
        });
    test.view->stop_loading();
    held_queue->resolve({});
    test.drain();
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
    EXPECT_EQ(selections, 0u);
    EXPECT_EQ(ready, 2u);
    EXPECT_EQ(completed, 1u);
}

TEST_CASE(an_invalid_webdriver_traversal_keeps_a_pending_navigation)
{
    FrameTraversal test;
    test.held_path = "/pending"sv;
    test.view->load_from_browser_ui(test.url("/pending"sv));
    spin_until("the pending navigation"sv, [&] { return test.server.holds_a_response(); });
    unsigned ready = 0;
    unsigned completed = 0;
    test.view->traverse_the_history_for_webdriver(
        []() -> Optional<i32> { return {}; },
        [&] { ++ready; },
        [&](bool) { ++completed; });
    test.drain();
    EXPECT_EQ(ready, 1u);
    EXPECT_EQ(completed, 0u);
    EXPECT(test.tab.has_uncommitted_navigation());
    EXPECT(test.view->is_loading());
    test.held_path = {};
    test.server.send_held_responses();
    spin_until("the preserved navigation"sv, [&] { return test.tab.active_document().creation_url() == test.url("/pending"sv); });
}

TEST_CASE(an_applied_back_reports_success_once_when_a_push_precedes_the_last_response)
{
    unsigned completed = 0;
    PendingSiblingForwards test { {}, true };
    test.navigate(test.url("/middle"sv));
    test.visit_both_and_go_back();
    test.traverse(2);
    test.held_path = "/middle"sv;
    test.hold_sibling = true;
    test.view->traverse_the_history_for_webdriver(
        [&] { return test.history.step_at_delta(-2); }, nullptr,
        [&](bool applied) {
            EXPECT(applied);
            ++completed;
        });
    spin_until("both pending Back responses"sv, [&] { return test.server.holds_a_response() && test.sibling_server.holds_a_response(); });
    auto operation_id = test.sibling().ongoing_navigation().get<WebView::OngoingTraversal>().operation_id;
    auto original_target = test.tab.history_step_for_testing(operation_id)->target_step();
    test.server.send_held_responses();
    spin_until("the first frame's Back"sv, [&] { return test.frame().active_document().creation_url() == test.url("/middle"sv); });
    test.push();
    test.drain();
    EXPECT_EQ(completed, 1u);
    auto pushed_step = test.history.current_step();
    EXPECT_EQ(test.tab.history_step_for_testing(operation_id)->target_step(), original_target);
    auto on_history_changed = move(test.tab.on_session_history_changed);
    test.tab.on_session_history_changed = [&] {
        if (auto* run = test.tab.history_step_for_testing(operation_id))
            EXPECT_EQ(run->target_step(), original_target);
        if (on_history_changed)
            on_history_changed();
    };
    test.sibling_server.send_held_responses();
    test.wait_for_frame_traversals();
    test.tab.on_session_history_changed = move(on_history_changed);
    EXPECT_EQ(completed, 1u);
    EXPECT_EQ(test.history.current_step(), pushed_step);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
}

TEST_CASE(a_new_frame_can_load_while_a_frame_back_is_still_fetching)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.hold_traversal(-1);
    test.view->run_javascript(R"JS(
        const sibling = document.createElement('iframe');
        sibling.onload = () => document.title = 'loaded';
        sibling.src = '/s1';
        document.body.append(sibling);
    )JS"_string);
    EXPECT(wait_for_stop_result([&] { return test.view->title() == "loaded"_utf16; }));
    EXPECT_EQ(test.tab.children().last()->active_document().creation_url(), test.url("/s1"sv));
    EXPECT(test.server.holds_a_response());
    test.view->stop_loading();
    test.wait_for_frame_traversals();
    test.expect_frame("/two"sv);
}

TEST_CASE(a_parent_can_leave_while_a_frame_back_is_still_fetching)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.hold_traversal(-1);
    test.view->run_javascript("location.href = '/away'"_string);
    EXPECT(wait_for_stop_result([&] { return test.tab.active_document().creation_url() == test.url("/away"sv); }));
    EXPECT(wait_for_stop_result([&] { return test.server.held_requests_were_cancelled(); }));
    test.view->stop_loading();
    test.wait_for_frame_traversals();
    EXPECT_EQ(test.history.current_entry().url, test.url("/away"sv));
}

TEST_CASE(back_counts_from_the_parent_push_while_a_sibling_is_still_loading)
{
    PendingSiblingForwards test;
    test.navigate(test.url("/middle"sv));
    test.visit_both_and_go_back();
    test.expect_frame("/middle"sv);
    test.start_forward_and_push();
    test.activate_first_frame();

    // /two moved from step 3 into /middle's slot at step 1. The parent is at step 2.
    EXPECT(test.sibling_server.holds_a_response());
    EXPECT_EQ(test.history.current_used_step_index(), 2u);
    EXPECT_EQ(test.tab.effective_current_session_history_step_index(), 2u);
    test.traverse(-1);
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    test.expect_frame("/two"sv);
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.url("/s1"sv));
    test.sibling_server.send_held_responses();
}

enum class FirstToActivate {
    FrameWithGrandchild,
    Sibling,
};

static void start_sibling_forwards_with_a_grandchild_step(PendingSiblingForwards& test)
{
    test.view->run_javascript("frames[0][0].location = '/c2'"_string);
    spin_until("the grandchild-only step"sv, [&] { return test.history.current_used_step_index() == 1; });
    test.drain();
    test.visit_both_and_go_back();
    spin_until("the restored grandchild"sv, [&] { return !test.frame().children().is_empty() && test.frame().children().first()->active_document().creation_url() == test.url("/c2"sv); });
    test.drain();
    test.start_forward_and_push();
}

static void check_history_lengths_after_sibling_replacement(FirstToActivate first)
{
    PendingSiblingForwards test { "/one"sv };
    start_sibling_forwards_with_a_grandchild_step(test);
    if (first == FirstToActivate::FrameWithGrandchild) {
        test.activate_first_frame();
        test.sibling_server.send_held_responses();
    } else {
        test.sibling_server.send_held_responses();
        spin_until("the sibling activating"sv, [&] { return test.sibling().active_document().creation_url() == test.sibling_url(); });
        test.server.send_held_responses();
    }
    test.wait_for_frame_traversals();

    test.expect_frame("/two"sv);
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.sibling_url());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    // Both destinations are leaves. No later child creation can refresh stale history lengths.
    test.view->run_javascript(R"JS(
        onmessage = event => {
            if (event.source === frames[1])
                document.title = 'lengths:' + [history.length, frames[0].history.length, event.data];
        };
        const report = () => frames[1].postMessage('length', '*');
        sibling.addEventListener('load', report, { once: true });
        report();
    )JS"_string);
    spin_until("all three script-visible lengths"sv, [&] { return test.view->title().starts_with("lengths:"_utf16); });
    auto length = test.history.used_step_count();
    EXPECT_EQ(test.view->title(), Utf16String::formatted("lengths:{},{},{}", length, length, length));
}

TEST_CASE(a_stopped_sibling_sees_the_removal_of_a_grandchild_history_step)
{
    PendingSiblingForwards test { "/one"sv };
    start_sibling_forwards_with_a_grandchild_step(test);
    test.drain();
    EXPECT_EQ(test.history.used_step_count(), 3u);
    test.view->run_javascript("document.title = 'held:' + frames[1].history.length"_string);
    spin_until("the held sibling's history length"sv, [&] { return test.view->title().starts_with("held:"_utf16); });
    EXPECT_EQ(test.view->title(), "held:3"_utf16);
    test.activate_first_frame();
    test.drain();
    EXPECT(test.sibling_server.holds_a_response());
    test.view->stop_loading();
    EXPECT(wait_for_stop_result([&] { return test.sibling_server.held_requests_were_cancelled(); }));
    test.wait_for_frame_traversals();
    test.expect_frame("/two"sv);
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.url("/s1"sv));
    EXPECT_EQ(test.history.used_step_count(), 2u);
    test.view->run_javascript("document.title = 'lengths:' + [history.length, frames[0].history.length, frames[1].history.length]"_string);
    spin_until("the surviving documents' history lengths"sv, [&] { return test.view->title().starts_with("lengths:"_utf16); });
    EXPECT_EQ(test.view->title(), "lengths:2,2,2"_utf16);
}

TEST_CASE(a_sibling_activated_before_a_grandchild_step_disappears_gets_the_final_history_length)
{
    check_history_lengths_after_sibling_replacement(FirstToActivate::Sibling);
}

TEST_CASE(a_sibling_activated_after_a_grandchild_step_disappears_gets_the_final_history_length)
{
    check_history_lengths_after_sibling_replacement(FirstToActivate::FrameWithGrandchild);
}

namespace {

// A barrier only observes the queue. An iframe can still be fetching after it passes.
bool history_queue_drained(FrameTraversal& test)
{
    auto drained = Core::Promise<Empty>::construct();
    test.tab.append_history_queue_steps([drained](auto done) {
        drained->resolve({});
        done->resolve({});
    });
    return wait_for_stop_result([&] { return drained->is_resolved(); });
}

void start_pruned_sibling_forwards(PendingSiblingForwards& test)
{
    test.navigate(test.url("/middle"sv));
    test.visit_both_and_go_back();
    test.start_forward_and_push();
}

void finish_pruned_sibling(PendingSiblingForwards& test)
{
    auto pending = test.sibling_server.holds_a_response();
    EXPECT(pending);
    test.hold_sibling = false;
    test.sibling_server.send_held_responses();
    if (pending)
        EXPECT(wait_for_stop_result([&] { return test.sibling().active_document().creation_url() == test.sibling_url(); }));
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.sibling_url());
    EXPECT_EQ(test.sibling().active_session_history_entry(), test.sibling().current_session_history_entry());
}

}

TEST_CASE(a_failed_handoff_does_not_cancel_a_pending_sibling_or_block_back)
{
    PendingSiblingForwards test;
    test.navigate(test.url("/middle"sv));
    test.visit_both_and_go_back("localhost"sv);
    test.start_forward_and_push();
    test.server.send_held_responses();
    spin_until("the first frame's cross-site handoff"sv, [&] { return test.frame().is_being_handed_over(); });
    test.frame().discard_pending_host();
    EXPECT(wait_for_stop_result([&] { return test.frame().active_document().creation_url() == URL::about_error(); }));
    test.expect_frame("/middle"sv);

    test.view->traverse_the_history_by_delta(-1);
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    EXPECT(test.view->is_loading());
    finish_pruned_sibling(test);
    test.wait_for_frame_traversals();
    test.expect_frame("/middle"sv);
    EXPECT(!test.view->is_loading());
}

TEST_CASE(back_undoes_the_push_before_either_pruned_frame_responds)
{
    PendingSiblingForwards test;
    start_pruned_sibling_forwards(test);
    test.view->traverse_the_history_by_delta(-1);
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    EXPECT(test.view->can_navigate_forward());
    EXPECT(test.server.holds_a_response());
    EXPECT(test.sibling_server.holds_a_response());
    test.expect_frame("/middle"sv);
    test.held_path = {};
    test.server.send_held_responses();
    EXPECT(wait_for_stop_result([&] { return test.frame().active_document().creation_url() == test.url("/two"sv); }));
    test.expect_frame("/two"sv);
    finish_pruned_sibling(test);
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
}

TEST_CASE(a_ready_frame_then_back_then_a_late_sibling_apply_in_that_order)
{
    PendingSiblingForwards test;
    start_pruned_sibling_forwards(test);
    test.view->run_javascript(R"JS(
        const order = [];
        const record = step => {
            order.push(step);
            document.title = order.join(',');
        };
        document.querySelector('iframe').onload = () => record('first');
        onpopstate = () => record('back');
        sibling.onload = () => record('second');
        document.title = 'armed';
    )JS"_string);
    spin_until("the load and popstate listeners"sv, [&] { return test.view->title() == "armed"_utf16; });
    test.activate_first_frame();
    spin_until("the first load event"sv, [&] { return test.view->title() == "first"_utf16; });
    test.view->traverse_the_history_by_delta(-1);
    EXPECT(history_queue_drained(test));
    EXPECT(wait_for_stop_result([&] { return test.view->title() == "first,back"_utf16; }));
    test.expect_frame("/two"sv);
    finish_pruned_sibling(test);
    EXPECT(wait_for_stop_result([&] { return test.view->title() == "first,back,second"_utf16; }));
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    EXPECT(test.view->can_navigate_forward());
}

TEST_CASE(a_pruned_same_document_forward_settles_while_a_sibling_is_still_loading)
{
    PendingSiblingForwards test;
    test.navigate(test.url("/two"sv));
    test.view->run_javascript("frames[1].history.pushState(null, '', '#target'); document.title = 'target'"_string);
    spin_until("the sibling's same-document visit"sv, [&] { return test.view->title() == "target"_utf16; });
    test.drain();
    test.traverse(-2);
    test.held_path = "/two"sv;
    test.view->run_javascript(R"JS(
        const nav = frames[1].navigation;
        let errors = 0, signal, outcomes = ['pending', 'pending'];
        frames[0].navigation.onnavigate = () => history.pushState(null, '', '#new');
        nav.onnavigateerror = () => ++errors;
        nav.onnavigate = event => signal = event.signal;
        const { committed, finished } = nav.forward();
        [committed, finished].forEach((promise, i) => {
            promise.then(() => outcomes[i] = 'fulfilled', error => outcomes[i] = error.name);
        });
        Promise.allSettled([committed, finished]).then(() => {
            document.title = 'settled:' + outcomes;
        });
    )JS"_string);
    spin_until("the slow frame"sv, [&] { return test.server.holds_a_response(); });
    EXPECT(history_queue_drained(test));
    EXPECT(test.frame().has_outstanding_history_load());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT_EQ(test.sibling().active_session_history_entry()->url, test.url("/s1"sv));
    EXPECT(wait_for_stop_result([&] { return test.view->title().starts_with("settled:"_utf16); }));
    EXPECT_EQ(test.view->title(), "settled:AbortError,AbortError"_utf16);
    test.view->stop_loading();
    test.wait_for_frame_traversals();
    test.view->run_javascript("document.title = 'result:' + [errors, signal?.aborted, ...outcomes]"_string);
    spin_until("the skipped traversal's signal and promises"sv, [&] { return test.view->title().starts_with("result:"_utf16); });
    EXPECT_EQ(test.view->title(), "result:1,true,AbortError,AbortError"_utf16);
}

TEST_CASE(a_frame_navigation_api_forward_rejects_on_204_while_a_sibling_is_still_loading)
{
    PendingSiblingForwards test;
    test.navigate(test.url("/middle"sv));
    test.visit_both_and_go_back();
    test.held_path = "/two"sv;
    test.no_content = true;
    test.hold_sibling = true;
    test.view->run_javascript(R"JS(
        const nav = frames[0].navigation;
        let errors = 0;
        nav.onnavigateerror = () => ++errors;
        const { committed, finished } = nav.forward();
        Promise.allSettled([committed, finished]).then(results => {
            document.title = 'settled:' + [errors, ...results.map(r => r.reason?.name ?? r.status)];
        });
    )JS"_string);
    spin_until("both requests"sv, [&] { return test.server.holds_a_response() && test.sibling_server.holds_a_response(); });
    test.push();
    EXPECT(history_queue_drained(test));
    test.server.send_held_responses();
    EXPECT(wait_for_stop_result([&] { return test.view->title().starts_with("settled:"_utf16); }));
    EXPECT_EQ(test.view->title(), "settled:1,AbortError,AbortError"_utf16);
    EXPECT(test.sibling_server.holds_a_response());
    test.view->stop_loading();
    test.wait_for_frame_traversals();
    test.view->run_javascript("document.title = 'errors:' + errors"_string);
    spin_until("the final error count"sv, [&] { return test.view->title().starts_with("errors:"_utf16); });
    EXPECT_EQ(test.view->title(), "errors:1"_utf16);
}

TEST_CASE(a_hung_sibling_does_not_block_script_back_or_forward)
{
    PendingSiblingForwards test;
    start_pruned_sibling_forwards(test);
    test.activate_first_frame();
    test.view->run_javascript(R"JS(
        onpopstate = () => document.title = 'pop:' + location.hash;
        history.back();
    )JS"_string);
    auto went_back = wait_for_stop_result([&] { return test.view->title() == "pop:"_utf16; });
    EXPECT(went_back);
    if (went_back) {
        test.view->run_javascript("history.forward()"_string);
        EXPECT(wait_for_stop_result([&] { return test.view->title() == "pop:#new"_utf16; }));
        EXPECT(history_queue_drained(test));
        EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    }
    EXPECT(test.sibling_server.holds_a_response());
    test.view->stop_loading();
    EXPECT(wait_for_stop_result([&] { return test.sibling_server.held_requests_were_cancelled(); }));
}

TEST_CASE(a_late_sibling_cannot_clear_a_newer_traversal_in_the_canceled_frame)
{
    PendingSiblingForwards test;
    start_pruned_sibling_forwards(test);
    // The first Back undoes the parent's push. Only the second Back changes /middle to /one.
    test.view->traverse_the_history_by_delta(-1);
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    EXPECT(test.server.holds_a_response());
    test.view->traverse_the_history_by_delta(-1);
    EXPECT(history_queue_drained(test));
    EXPECT(wait_for_stop_result([&] { return test.server.held_requests_were_cancelled(); }));
    test.expect_frame("/one"sv);
    EXPECT(test.sibling_server.holds_a_response());
    EXPECT_EQ(test.history.current_used_step_index(), 0u);
    if (!test.sibling_server.holds_a_response() || test.history.current_used_step_index() != 0)
        return;

    test.held_path = "/middle"sv;
    test.view->run_javascript(R"JS(
        const nav = frames[0].navigation;
        let signal;
        nav.onnavigate = event => signal = event.signal;
        history.forward();
    )JS"_string);
    EXPECT(wait_for_stop_result([&] { return test.server.holds_a_response(); }));
    if (!test.server.holds_a_response())
        return;
    // Prune the second Forward too, so both jobs can finish independently.
    test.view->run_javascript("history.pushState(null, '', '#again'); document.title = 'again'"_string);
    spin_until("the second parent push"sv, [&] { return test.view->title() == "again"_utf16; });
    EXPECT(history_queue_drained(test));
    finish_pruned_sibling(test);
    EXPECT(history_queue_drained(test));
    EXPECT(test.server.holds_a_response());
    test.view->run_javascript("document.title = 'aborted:' + signal?.aborted"_string);
    spin_until("the new traversal's signal"sv, [&] { return test.view->title().starts_with("aborted:"_utf16); });
    EXPECT_EQ(test.view->title(), "aborted:false"_utf16);
    test.held_path = {};
    test.server.send_held_responses();
    EXPECT(wait_for_stop_result([&] { return test.frame().active_document().creation_url() == test.url("/middle"sv); }));
    test.expect_frame("/middle"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#again"sv));
}

TEST_CASE(script_replace_does_not_supersede_a_pending_sibling_history_traversal)
{
    PendingSiblingForwards test;
    start_pruned_sibling_forwards(test);
    test.activate_first_frame();
    test.traverse(-1);
    test.view->run_javascript("frames[1].location.replace('/other'); document.title = 'attempted'"_string);
    spin_until("the replacement attempt"sv, [&] { return test.view->title() == "attempted"_utf16; });
    test.drain();
    finish_pruned_sibling(test);
    test.wait_for_frame_traversals();
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.sibling_url());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
}

TEST_CASE(stop_after_back_cancels_the_surviving_sibling)
{
    PendingSiblingForwards test;
    start_pruned_sibling_forwards(test);
    test.activate_first_frame();
    test.view->traverse_the_history_by_delta(-1);
    EXPECT(history_queue_drained(test));
    EXPECT(test.sibling_server.holds_a_response());
    EXPECT(test.view->is_loading());
    test.view->stop_loading();
    EXPECT(wait_for_stop_result([&] { return test.sibling_server.held_requests_were_cancelled() && !test.view->is_loading(); }));
    EXPECT_EQ(test.sibling().active_document().creation_url(), test.url("/s1"sv));
    test.expect_frame("/two"sv);
    EXPECT_EQ(test.history.current_used_step_index(), 1u);
    EXPECT(test.view->can_navigate_forward());
}

TEST_CASE(removing_a_pruned_frame_does_not_abort_its_sibling)
{
    PendingSiblingForwards test;
    start_pruned_sibling_forwards(test);
    EXPECT(history_queue_drained(test));
    test.view->run_javascript("document.querySelector('iframe').remove()"_string);
    EXPECT(wait_for_stop_result([&] { return test.tab.children().size() == 1 && test.server.held_requests_were_cancelled(); }));
    finish_pruned_sibling(test);
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
}

static void start_pruned_frame_forward(FrameTraversal& test, StringView host = "127.0.0.1"sv)
{
    test.navigate(test.server.url(host, "/two"sv));
    test.traverse(-1);
    test.hold_traversal();
    test.push();
    EXPECT(history_queue_drained(test));
    EXPECT(test.server.holds_a_response());
    EXPECT(test.view->is_loading());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
}

static void check_navigation_superseding_a_frame_forward(bool sniffing)
{
    Test::PageServer replacement { [](StringView) {
        return Test::PageResponse { .status = "204 No Content"sv, .hold = true };
    } };
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    IGNORE_USE_IN_ESCAPING_LAMBDA bool headers_received = false;
    if (sniffing) {
        test.view->did_connect_devtools_client();
        test.view->on_network_response_headers_received = [&](auto, auto, auto const&, auto const&, auto) { headers_received = true; };
        test.hold_for_sniffing = true;
    }
    test.hold_traversal();
    if (sniffing) {
        spin_until("the response headers"sv, [&] { return headers_received; });
        test.view->on_network_response_headers_received = nullptr;
    }
    test.push();
    EXPECT(history_queue_drained(test));
    EXPECT(test.frame().has_outstanding_history_load());
    EXPECT(test.server.holds_a_response());

    // Nothing activates on a 204, so replacing the navigation must itself cancel the old load.
    test.frame().navigate(replacement.url("127.0.0.1"sv, "/empty"sv));
    spin_until("the replacement request"sv, [&] { return replacement.holds_a_response(); });
    replacement.send_held_responses();
    spin_until("the replacement ending"sv, [&] { return !test.frame().ongoing_navigation_id().has_value(); });
    EXPECT(history_queue_drained(test));
    EXPECT(wait_for_stop_result([&] { return test.server.held_requests_were_cancelled(); }));
    EXPECT(!test.frame().has_outstanding_history_load());
    EXPECT(!test.view->is_loading());
    test.expect_frame("/one"sv);
    test.release();
}

TEST_CASE(a_navigation_returning_204_supersedes_a_frame_forward_waiting_for_headers)
{
    check_navigation_superseding_a_frame_forward(false);
}

TEST_CASE(a_navigation_returning_204_supersedes_a_frame_forward_waiting_for_body_bytes)
{
    check_navigation_superseding_a_frame_forward(true);
}

TEST_CASE(stop_from_a_history_change_callback_during_frame_population)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    auto requests = test.second_frame_requests;
    test.view->run_javascript(R"JS(
        frames[0].navigation.onnavigate = () => history.pushState(null, '', '#new');
        document.title = 'armed';
    )JS"_string);
    spin_until("the navigate handler"sv, [&] { return test.view->title() == "armed"_utf16; });

    // The push transfers ownership before the renderer replies to start population.
    IGNORE_USE_IN_ESCAPING_LAMBDA bool stopped = false;
    auto original_callback = move(test.tab.on_session_history_changed);
    test.tab.on_session_history_changed = [&] {
        if (!stopped && test.frame().has_outstanding_history_load()) {
            stopped = true;
            test.view->stop_loading();
            EXPECT(!test.frame().has_outstanding_history_load());
        }
    };
    test.view->traverse_the_history_by_delta(1);
    EXPECT(wait_for_stop_result([&] { return stopped; }));
    test.tab.on_session_history_changed = move(original_callback);
    EXPECT(history_queue_drained(test));
    EXPECT(!test.frame().has_outstanding_history_load());
    EXPECT(!test.view->is_loading());
    test.view->run_javascript("fetch('/probe').then(() => document.title = 'checked')"_string);
    spin_until("the request after Stop"sv, [&] { return test.view->title() == "checked"_utf16; });
    EXPECT_EQ(test.second_frame_requests, requests);
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
}

TEST_CASE(stopping_a_pruned_forward_preserves_a_load_started_by_the_loading_callback)
{
    FrameTraversal test;
    start_pruned_frame_forward(test);
    auto destination = test.url("/new"sv);
    IGNORE_USE_IN_ESCAPING_LAMBDA bool started = false;
    test.view->on_loading_state_change = [&](bool loading) {
        if (!loading && !started) {
            started = true;
            test.view->load_from_browser_ui(destination);
        }
    };
    test.view->stop_loading();
    EXPECT(wait_for_stop_result([&] { return test.tab.active_document().creation_url() == destination; }));
    test.view->on_loading_state_change = nullptr;
    EXPECT(started);
    EXPECT(wait_for_stop_result([&] { return test.server.held_requests_were_cancelled(); }));
}

static void check_stop_when_back_supersedes_a_pruned_forward(bool change_parent)
{
    FrameTraversal test;
    test.navigate(test.url("/middle"sv));
    start_pruned_frame_forward(test);
    if (!change_parent)
        test.traverse(-1);
    auto index = test.history.current_used_step_index();
    EXPECT_EQ(index, change_parent ? 2u : 1u);

    // Replacing a load need not signal idle. If it does, Stop must see a consistent traversal.
    IGNORE_USE_IN_ESCAPING_LAMBDA bool stopped = false;
    test.view->on_loading_state_change = [&](bool loading) {
        if (!loading && !stopped && test.frame().active_document().creation_url() == test.url("/middle"sv)) {
            stopped = true;
            test.view->stop_loading();
        }
    };
    test.view->traverse_the_history_by_delta(change_parent ? -2 : -1);
    EXPECT(history_queue_drained(test));
    test.view->on_loading_state_change = nullptr;
    EXPECT(wait_for_stop_result([&] { return test.server.held_requests_were_cancelled(); }));
    EXPECT(!test.frame().ongoing_navigation().has<WebView::OngoingTraversal>());
    EXPECT(!test.tab.browser_history_traversal_for_testing().has_value());
    if (stopped) {
        EXPECT_EQ(test.history.current_used_step_index(), index);
        test.expect_frame("/middle"sv);
        if (test.history.current_used_step_index() == index)
            test.traverse(change_parent ? -2 : -1);
    }
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_used_step_index(), 0u);
}

TEST_CASE(stop_during_back_does_not_leave_a_frame_claimed_by_an_abandoned_traversal)
{
    check_stop_when_back_supersedes_a_pruned_forward(true);
}

TEST_CASE(stop_during_frame_only_back_is_honored_before_dispatch)
{
    check_stop_when_back_supersedes_a_pruned_forward(false);
}

TEST_CASE(a_cross_site_handoff_can_start_after_the_parent_push_is_undone)
{
    FrameTraversal test;
    start_pruned_frame_forward(test, "localhost"sv);
    test.view->traverse_the_history_by_delta(-1);
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    EXPECT(test.server.holds_a_response());
    EXPECT(!test.frame().has_remote_host());
    test.held_path = {};
    test.server.send_held_responses();
    EXPECT(wait_for_stop_result([&] { return test.frame().has_remote_host() && !test.frame().is_being_handed_over(); }));
    EXPECT_EQ(test.frame().active_document().creation_url(), test.server.url("localhost"sv, "/two"sv));
    EXPECT_EQ(test.frame().current_session_history_entry(), test.frame().active_session_history_entry());
    EXPECT_EQ(test.history.current_entry().url, test.url("/page"sv));
    EXPECT(test.view->can_navigate_forward());
}

TEST_CASE(back_interrupts_a_reload_waiting_for_a_response)
{
    TestFixture fixture { "TestBackInterruptsReload"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA bool hold = false;
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = hold && path == "/second"sv };
    } };
    auto view = fixture.create_view();
    auto first = server.url("127.0.0.1"sv, "/first"sv);
    load_page(*view, first);
    load_page(*view, server.url("127.0.0.1"sv, "/second"sv));
    hold = true;
    view->reload();
    spin_until("the pending reload"sv, [&] { return server.holds_a_response(); });
    view->traverse_the_history_by_delta(-1);
    EXPECT(wait_for_stop_result([&] { return server.held_requests_were_cancelled() && view->traversable().active_document().creation_url() == first; }));
    server.drop_held_responses();
}

TEST_CASE(closing_a_tab_interrupts_a_frame_back_waiting_for_a_response)
{
    bool closed = false;
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.hold_traversal(-1);
    test.view->on_close = [&] { closed = true; };
    test.view->request_close();
    EXPECT(wait_for_stop_result([&] { return closed && test.server.held_requests_were_cancelled(); }));
    if (!closed)
        test.server.drop_held_responses();
}

TEST_CASE(closing_a_tab_releases_a_pruned_frame_request)
{
    bool closed = false;
    FrameTraversal test;
    start_pruned_frame_forward(test);
    test.view->on_close = [&] { closed = true; };
    test.view->request_close();
    EXPECT(wait_for_stop_result([&] { return closed && test.server.held_requests_were_cancelled(); }));
    if (!closed)
        test.server.drop_held_responses();
}

TEST_CASE(crashing_the_display_page_releases_a_pruned_frame_request)
{
    FrameTraversal test;
    start_pruned_frame_forward(test);
    bool crashed = false;
    test.view->on_web_content_crashed = [&](auto) { crashed = true; };
    test.view->page().client().shutdown();
    EXPECT(wait_for_stop_result([&] { return crashed && test.server.held_requests_were_cancelled(); }));
    test.view->on_web_content_crashed = nullptr;
    EXPECT(!test.tab.is_loading_child_for_traversal());
}

TEST_CASE(resetting_history_releases_a_pruned_frame_request)
{
    FrameTraversal test;
    start_pruned_frame_forward(test);
    test.view->page().reset_state_for_testing();
    EXPECT(wait_for_stop_result([&] { return test.history.used_step_count() == 1 && test.server.held_requests_were_cancelled(); }));
    EXPECT(!test.tab.is_loading_child_for_traversal());
    EXPECT_EQ(test.history.used_step_count(), 1u);
    EXPECT(history_queue_drained(test));
}

TEST_CASE(a_webdriver_frame_traversal_completes_once_before_the_pruned_response)
{
    unsigned ready = 0;
    unsigned completed = 0;
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.held_path = "/two"sv;
    test.view->traverse_the_history_for_webdriver(
        [&] { return test.history.step_at_delta(1); },
        [&] { ++ready; },
        [&](bool applied) {
            EXPECT(!applied);
            ++completed;
        });
    spin_until("the WebDriver Forward"sv, [&] { return test.server.holds_a_response(); });
    test.push();
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(ready, 1u);
    EXPECT_EQ(completed, 1u);
    EXPECT(test.server.holds_a_response());
    test.held_path = {};
    test.server.send_held_responses();
    EXPECT(wait_for_stop_result([&] { return test.frame().active_document().creation_url() == test.url("/two"sv); }));
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(ready, 1u);
    EXPECT_EQ(completed, 1u);
}

TEST_CASE(bidi_acknowledges_a_started_frame_forward_once_before_the_response)
{
    unsigned replies = 0;
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.held_path = "/two"sv;
    JsonObject params;
    params.set("context"sv, WebView::WebDriverBiDi::navigable_id(test.tab));
    params.set("delta"sv, 1);
    WebView::WebDriverBiDi::browsing_context_traverse_history(params, [&](auto response) {
        ++replies;
        EXPECT(!response.is_error());
    });
    spin_until("the BiDi Forward"sv, [&] { return test.server.holds_a_response(); });
    EXPECT_EQ(replies, 1u);
    test.push();
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(replies, 1u);
    EXPECT(test.server.holds_a_response());
    test.held_path = {};
    test.server.send_held_responses();
    EXPECT(wait_for_stop_result([&] { return test.frame().active_document().creation_url() == test.url("/two"sv); }));
    EXPECT(history_queue_drained(test));
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
    EXPECT_EQ(replies, 1u);
}

TEST_CASE(stop_before_dispatch_settles_an_iframes_navigation_api_forward)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.held_path = "/two"sv;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool stopped = false;
    test.view->on_loading_state_change = [&](bool loading) {
        if (loading && !stopped) {
            stopped = true;
            test.view->stop_loading();
        }
    };
    test.view->run_javascript(R"JS(
        const nav = frames[0].navigation;
        let events = 0, errors = 0;
        nav.onnavigate = () => ++events;
        nav.onnavigateerror = () => ++errors;
        const { committed, finished } = nav.forward();
        Promise.allSettled([committed, finished]).then(results => {
            document.title = 'settled:' + [events, errors, ...results.map(r => r.reason?.name ?? r.status)];
        });
    )JS"_string);
    spin_until("Stop before dispatch"sv, [&] { return stopped; });
    test.view->on_loading_state_change = nullptr;
    EXPECT(history_queue_drained(test));
    EXPECT(wait_for_stop_result([&] { return test.view->title().starts_with("settled:"_utf16); }));
    EXPECT_EQ(test.view->title(), "settled:0,0,AbortError,AbortError"_utf16);
    test.expect_frame("/one"sv);

    // A retry must issue a new traversal even though it targets the same key.
    test.view->run_javascript(R"JS(
        const retry = nav.forward();
        document.title = 'retry:' + [retry.committed === committed, retry.finished === finished];
    )JS"_string);
    spin_until("the retry promises"sv, [&] { return test.view->title().starts_with("retry:"_utf16); });
    EXPECT_EQ(test.view->title(), "retry:false,false"_utf16);
    EXPECT(wait_for_stop_result([&] { return test.server.holds_a_response(); }));
    test.release();
    test.expect_frame("/two"sv);
}

static void check_pruned_navigation_api_forward(FrameForwardFailure failure)
{
    FrameTraversal test;
    test.navigate(test.url("/two"sv));
    test.traverse(-1);
    test.no_content = failure == FrameForwardFailure::NoContent;
    test.held_path = "/two"sv;
    test.view->run_javascript(R"JS(
        const nav = frames[0].navigation;
        let aborts = 0, errors = 0, results = [];
        const report = () => document.title = 'result:' + [aborts, errors, ...results].join(',');
        nav.onnavigate = event => event.signal.onabort = () => { ++aborts; report(); };
        nav.onnavigateerror = () => { ++errors; report(); };
        const { committed, finished } = nav.forward();
        Promise.allSettled([committed, finished]).then(outcomes => {
            results = outcomes.map(outcome => outcome.reason?.name ?? outcome.status);
            report();
        });
    )JS"_string);
    spin_until("the Navigation API Forward"sv, [&] { return test.server.holds_a_response(); });
    test.push();
    EXPECT(history_queue_drained(test));
    test.view->run_javascript("document.title = 'pending:' + [aborts, errors, ...results].join(',')"_string);
    spin_until("the pending promises"sv, [&] { return test.view->title().starts_with("pending:"_utf16); });
    EXPECT_EQ(test.view->title(), "pending:0,0"_utf16);
    if (failure == FrameForwardFailure::Stop) {
        test.view->stop_loading();
        EXPECT(wait_for_stop_result([&] { return test.server.held_requests_were_cancelled(); }));
    } else {
        test.held_path = {};
        test.server.send_held_responses();
    }
    EXPECT(wait_for_stop_result([&] { return test.view->title() == "result:1,1,AbortError,AbortError"_utf16; }));
    EXPECT(history_queue_drained(test));
    test.view->run_javascript("document.title = 'final:' + [aborts, errors, ...results].join(',')"_string);
    spin_until("the final promise results"sv, [&] { return test.view->title().starts_with("final:"_utf16); });
    EXPECT_EQ(test.view->title(), "final:1,1,AbortError,AbortError"_utf16);
    test.expect_frame("/one"sv);
    EXPECT_EQ(test.history.current_entry().url, test.url("/page#new"sv));
}

TEST_CASE(stop_settles_a_pruned_navigation_api_forward_once)
{
    check_pruned_navigation_api_forward(FrameForwardFailure::Stop);
}

TEST_CASE(a_204_settles_a_pruned_navigation_api_forward_once)
{
    check_pruned_navigation_api_forward(FrameForwardFailure::NoContent);
}

TEST_CASE(a_browser_navigation_during_a_cross_site_handoff_preserves_the_intermediate_entry)
{
    TestFixture fixture { "TestBrowserNavigationDuringHandoff"sv };
    Test::PageServer server { [](StringView path) {
        if (path == "/a"sv)
            return Test::PageResponse { .body = R"(<script>onpagehide = () => console.log("leaving A");</script>)"sv };
        return Test::PageResponse { .body = "<title>B</title>"sv };
    } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    auto b = server.url("localhost"sv, "/b"sv);
    load_page(*view, a);

    // The old page sends its pagehide message before acknowledging the unload on the same connection.
    IGNORE_USE_IN_ESCAPING_LAMBDA bool requested_a = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (requested_a || !log || log->arguments.size() != 1 || !log->arguments[0].is_string() || log->arguments[0].as_string() != "leaving A"sv)
            return;
        EXPECT(view->traversable().active_document().unload_counter() > 0);
        requested_a = true;
        view->load_from_browser_ui(a);
    };
    view->start_sending_console_output(true, false);
    IGNORE_USE_IN_ESCAPING_LAMBDA bool loaded_a_again = false;
    view->on_load_finish = [&](auto const& url) { loaded_a_again |= requested_a && url == a; };
    view->load_from_browser_ui(b);
    spin_until("A loading again"sv, [&] { return loaded_a_again; });
    view->on_console_message = nullptr;

    IGNORE_USE_IN_ESCAPING_LAMBDA bool went_back_to_b = false;
    view->on_load_finish = [&](auto const& url) { went_back_to_b |= url == b; };
    view->traverse_the_history_by_delta(-1);
    spin_until("Back reaching B"sv, [&] { return went_back_to_b; });
    view->on_load_finish = nullptr;
}

TEST_CASE(a_browser_navigation_survives_an_earlier_commit_in_the_same_page)
{
    TestFixture fixture { "TestNavigationDuringCommit"sv };
    Test::PageServer server { [](StringView path) {
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv, .hold = path == "/held"sv };
    } };
    auto destination = server.url("127.0.0.1"sv, "/held"sv);
    for (auto const& intermediate : { URL::about_blank(), server.url("127.0.0.1"sv, "/intermediate"sv) }) {
        auto view = fixture.create_view();
        auto& traversable = view->traversable();
        RefPtr<Core::Promise<Empty>> resume_history;
        traversable.append_history_queue_steps([&](auto done) { resume_history = move(done); });
        spin_until("the history queue pausing"sv, [&] { return !!resume_history; });

        IGNORE_USE_IN_ESCAPING_LAMBDA Vector<URL::URL> commits;
        view->on_top_level_navigation_commit = [&] { commits.append(traversable.active_document().creation_url()); };
        view->load_from_browser_ui(intermediate);
        spin_until("the first navigation being finalized"sv, [&] { return traversable.navigation_being_finalized(); });
        view->load_from_browser_ui(destination);
        spin_until("the second request"sv, [&] { return !server.held_requests_were_cancelled(); });

        resume_history->resolve({});
        spin_until("the first commit"sv, [&] { return !commits.is_empty(); });
        server.send_held_responses();
        spin_until("both navigations ending"sv, [&] {
            return !traversable.ongoing_navigation_id().has_value() && !traversable.navigation_being_finalized();
        });
        view->on_top_level_navigation_commit = nullptr;
        EXPECT_EQ(commits, (Vector { intermediate, destination }));
    }
}

TEST_CASE(a_browser_navigation_before_a_cross_site_handoff_continues_after_it)
{
    TestFixture fixture { "TestBrowserNavigationBeforeHandoff"sv };
    Test::PageServer server { [](StringView) { return Test::PageResponse { .body = "<!DOCTYPE html>"sv }; } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    auto b = server.url("localhost"sv, "/b"sv);
    load_page(*view, a);
    auto step_of_a = view->traversable().session_history().current_step();

    IGNORE_USE_IN_ESCAPING_LAMBDA Vector<URL::URL> activated_urls;
    view->on_top_level_navigation_commit = [&] { activated_urls.append(view->traversable().active_document().creation_url()); };
    view->load_from_browser_ui(b);

    // The page hosting B has yet to answer the job that hands the navigable over to it.
    spin_until("B being finalized"sv, [&] { return view->traversable().navigation_being_finalized(); });
    EXPECT(!view->traversable().is_being_handed_over());
    view->load_from_browser_ui(a);

    spin_until("both navigations ending"sv, [&] {
        return !view->traversable().ongoing_navigation_id().has_value() && !view->traversable().navigation_being_finalized();
    });
    view->on_top_level_navigation_commit = nullptr;

    EXPECT_EQ(activated_urls, (Vector { b, a }));
    EXPECT_EQ(view->traversable().session_history().current_step(), step_of_a + 1);
}

TEST_CASE(a_navigation_waiting_for_a_handoff_keeps_its_revoked_blob)
{
    TestFixture fixture { "TestBlobNavigationDuringHandoff"sv };
    Test::PageServer server { [](StringView path) {
        if (path == "/a"sv)
            return Test::PageResponse { .body = R"(<script>onpagehide = () => console.log("leaving A");</script>)"sv };
        return Test::PageResponse { .body = "<title>B</title>"sv };
    } };
    auto view = fixture.create_view();
    load_page(*view, server.url("127.0.0.1"sv, "/a"sv));

    auto& store = *view->session().blob_url_store;
    auto body = "<title>Blob</title>"sv;
    auto data = MUST(Core::AnonymousBuffer::create_with_size(body.length()));
    body.bytes().copy_to(Bytes { data.data<u8>(), data.size() });
    auto origin = URL::Parser::basic_parse("http://a.test/"sv)->origin();
    auto [url_in_store, token] = store.add_an_entry({ .object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = 0, .type = "text/html"_string, .data = move(data) }, .origin = origin, .environment_policy_container = {} }, origin, WeakPtr<WebView::WebContentClient> {});
    auto url = URL::Parser::basic_parse(url_in_store.to_utf8()).release_value();
    url.set_blob_url_entry(URL::BlobURLEntry { .object = URL::BlobURLEntry::Blob { .token = token, .object = nullptr }, .environment = { .origin = origin } });

    // The caller's handle is the last one on the entry, and is dropped once the navigation is waiting.
    auto handle = WebView::BlobURLHandle::for_url(&store, url);
    store.remove_entries_added_by({ url_in_store }, WeakPtr<WebView::WebContentClient> {});

    IGNORE_USE_IN_ESCAPING_LAMBDA bool started = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (started || !log || log->arguments.size() != 1 || !log->arguments[0].is_string() || log->arguments[0].as_string() != "leaving A"sv)
            return;
        EXPECT(view->traversable().is_being_handed_over());
        started = true;
        view->load(view->traversable().prepare_navigation(url));
        handle = {};
    };
    view->start_sending_console_output(true, false);
    view->load_from_browser_ui(server.url("localhost"sv, "/b"sv));
    spin_until("the blob loading"sv, [&] { return view->title() == "Blob"sv; });
    view->on_console_message = nullptr;
}

TEST_CASE(a_stop_during_a_cross_site_handoff_cancels_a_waiting_browser_navigation)
{
    TestFixture fixture { "TestStopDuringHandoff"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t requests_for_c = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/a"sv)
            return Test::PageResponse { .body = R"(<script>onpagehide = () => console.log("leaving A");</script>)"sv };
        if (path == "/c"sv)
            ++requests_for_c;
        return Test::PageResponse { .body = "<title>B</title>"sv };
    } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    auto b = server.url("localhost"sv, "/b"sv);
    auto c = server.url("127.0.0.1"sv, "/c"sv);
    load_page(*view, a);

    IGNORE_USE_IN_ESCAPING_LAMBDA bool stopped = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (stopped || !log || log->arguments.size() != 1 || !log->arguments[0].is_string() || log->arguments[0].as_string() != "leaving A"sv)
            return;
        EXPECT(view->traversable().is_being_handed_over());
        view->load_from_browser_ui(c);
        view->stop_loading();
        stopped = true;
    };
    view->start_sending_console_output(true, false);
    view->load_from_browser_ui(b);
    spin_until("the handoff to B ending"sv, [&] { return stopped && !view->traversable().is_being_handed_over(); });
    view->on_console_message = nullptr;

    EXPECT(!view->traversable().has_uncommitted_navigation());
    EXPECT_EQ(view->traversable().active_document().creation_url(), b);
    EXPECT_EQ(requests_for_c, 0u);
}

TEST_CASE(a_stop_during_a_cross_site_handoff_cancels_a_browser_navigation_started_before_it)
{
    TestFixture fixture { "TestStopDuringHandoffAfterEarlierNavigation"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA size_t requests_for_c = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/a"sv)
            return Test::PageResponse { .body = R"(<script>onpagehide = () => console.log("leaving A");</script>)"sv };
        if (path == "/c"sv)
            ++requests_for_c;
        return Test::PageResponse { .body = "<title>B</title>"sv };
    } };
    auto view = fixture.create_view();
    auto a = server.url("127.0.0.1"sv, "/a"sv);
    auto b = server.url("localhost"sv, "/b"sv);
    auto c = server.url("127.0.0.1"sv, "/c"sv);
    load_page(*view, a);

    IGNORE_USE_IN_ESCAPING_LAMBDA bool stopped = false;
    view->on_console_message = [&](WebView::ConsoleOutput output) {
        auto const* log = output.output.get_pointer<WebView::ConsoleLog>();
        if (stopped || !log || log->arguments.size() != 1 || !log->arguments[0].is_string() || log->arguments[0].as_string() != "leaving A"sv)
            return;
        EXPECT(view->traversable().active_document().unload_counter() > 0);
        view->stop_loading();
        stopped = true;
    };
    view->start_sending_console_output(true, false);
    view->load_from_browser_ui(b);

    // The page hosting B has yet to answer the job that hands the navigable over to it.
    spin_until("B being finalized"sv, [&] { return view->traversable().navigation_being_finalized(); });
    EXPECT(!view->traversable().is_being_handed_over());
    view->load_from_browser_ui(c);

    spin_until("both navigations ending"sv, [&] {
        return stopped && !view->traversable().ongoing_navigation_id().has_value() && !view->traversable().navigation_being_finalized();
    });
    view->on_console_message = nullptr;

    EXPECT_EQ(view->traversable().active_document().creation_url(), b);
    EXPECT_EQ(requests_for_c, 0u);
}

TEST_CASE(a_browser_navigation_reports_its_final_url_before_committing)
{
    TestFixture fixture { "TestBrowserSearch"sv };
    Test::PageServer server { [](StringView path) {
        if (path == "/redirect"sv)
            return Test::PageResponse { .status = "302 Found"sv, .headers = "Location: /results\r\n"sv };
        return Test::PageResponse { .body = "<title>Results</title>"sv };
    } };
    auto results = server.url("127.0.0.1"sv, "/results"sv);
    auto redirect = server.url("127.0.0.1"sv, "/redirect"sv);
    for (auto const& initial_url : { results, redirect }) {
        IGNORE_USE_IN_ESCAPING_LAMBDA Optional<Utf16String> loading;
        IGNORE_USE_IN_ESCAPING_LAMBDA Vector<URL::URL> displayed_urls;
        IGNORE_USE_IN_ESCAPING_LAMBDA bool committed = false;
        IGNORE_USE_IN_ESCAPING_LAMBDA bool finished = false;
        auto view = fixture.create_view();
        view->on_load_start = [&] { loading = view->traversable().tracked_load_navigation_id(); };
        view->on_url_change = [&](auto const& url) {
            EXPECT(!committed);
            displayed_urls.append(url);
        };
        view->on_top_level_navigation_commit = [&] {
            EXPECT(loading.has_value());
            EXPECT_EQ(view->traversable().active_document_load().navigation_id, loading);
            committed = true;
        };
        view->on_load_finish = [&](auto const&) { finished = true; };
        view->load_from_browser_ui(initial_url);
        spin_until("the browser navigation finishing"sv, [&] { return finished; });
        EXPECT(committed);
        if (initial_url == redirect)
            EXPECT_EQ(displayed_urls, (Vector { redirect, results }));
        else
            EXPECT_EQ(displayed_urls, (Vector { results }));
    }
}

TEST_CASE(only_a_pending_navigation_that_the_user_started_changes_the_displayed_url)
{
    TestFixture fixture { "TestDisplayedURL"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA unsigned pending_requests = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/pending"sv) {
            ++pending_requests;
            return Test::PageResponse { .hold = true };
        }
        return Test::PageResponse { .body = "<!DOCTYPE html><a style='position:fixed;inset:0' href='/pending'>link</a>"sv };
    } };
    auto page = server.url("127.0.0.1"sv, "/page"sv);
    auto pending = server.url("127.0.0.1"sv, "/pending"sv);
    auto view = fixture.create_view();
    load_page(*view, page);

    for (auto modifiers : { Web::UIEvents::Mod_None, static_cast<Web::UIEvents::KeyModifier>(Web::UIEvents::Mod_PlatformCtrl | Web::UIEvents::Mod_Alt) }) {
        auto requests_before_click = pending_requests;
        for (auto type : { Web::MouseEvent::Type::MouseDown, Web::MouseEvent::Type::MouseUp }) {
            view->enqueue_input_event(Web::MouseEvent {
                .type = type,
                .position = { 100, 100 },
                .screen_position = { 100, 100 },
                .button = Web::UIEvents::MouseButton::Primary,
                .buttons = type == Web::MouseEvent::Type::MouseDown ? Web::UIEvents::MouseButton::Primary : Web::UIEvents::MouseButton::None,
                .modifiers = modifiers,
                .click_count = 1,
                .browser_data = nullptr,
            });
        }
        spin_until("the request for the link"sv, [&] { return pending_requests > requests_before_click; });
        EXPECT_EQ(view->displayed_url(), page);
    }

    auto requests_before_load = pending_requests;
    view->load_for_extension(pending);
    spin_until("the request of an extension"sv, [&] { return pending_requests > requests_before_load; });
    EXPECT_EQ(view->displayed_url(), page);

    requests_before_load = pending_requests;
    view->load_from_browser_ui(pending);
    spin_until("the request of the browser's UI"sv, [&] { return pending_requests > requests_before_load; });
    EXPECT_EQ(view->displayed_url(), pending);

    auto new_tab = fixture.create_view();
    new_tab->load(new_tab->traversable().prepare_navigation(pending));
    EXPECT_EQ(new_tab->displayed_url(), pending);
}

TEST_CASE(a_page_that_holds_up_a_load_gets_its_url_displayed_again)
{
    TestFixture fixture { "TestDisplayedURLOfHeldUpLoad"sv };
    ByteString page_body;
    IGNORE_USE_IN_ESCAPING_LAMBDA unsigned pending_requests = 0;
    Test::PageServer server { [&](StringView path) {
        if (path == "/pending"sv) {
            ++pending_requests;
            return Test::PageResponse { .hold = true };
        }
        if (path == "/frame"sv)
            return Test::PageResponse { .body = "<!DOCTYPE html><script>onmessage = () => { while (true); };</script>"sv };
        return Test::PageResponse { .body = path == "/page"sv ? page_body.view() : "<!DOCTYPE html>"sv };
    } };
    auto page = server.url("localhost"sv, "/page"sv);
    auto pending = server.url("127.0.0.1"sv, "/pending"sv);
    auto frame = server.url("127.0.0.1"sv, "/frame"sv);

    struct {
        StringView script;
        StringView next_host { "127.0.0.1"sv };
        bool page_leaves_first { false };
    } const pages[] = {
        { "onbeforeunload = hang"sv },
        { "onbeforeunload = () => { setTimeout(waitForServer); }"sv },
        { "onpagehide = hang"sv },
        { "onpagehide = hang"sv, "localhost"sv },
        { "hangFrame()"sv, "localhost"sv },
        { "onpagehide = hang"sv, "127.0.0.1"sv, true },
    };
    auto web_content_pids = [] {
        Vector<pid_t> pids;
        WebView::WebContentClient::for_each_client([&](auto& client) {
            pids.append(client.pid());
            return IterationDecision::Continue;
        });
        return pids;
    };
    auto close = [&](OwnPtr<WebView::HeadlessWebView> view) {
        auto pids = web_content_pids();
        view = nullptr;
        for (auto pid : pids)
            (void)Core::System::kill(pid, SIGKILL);
    };
    auto spin_for_three_seconds = [] {
        auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(3), [] { });
        timer->start();
        spin_until("three seconds"sv, [&] { return !timer->is_active(); });
    };
    for (auto const& [script, next_host, page_leaves_first] : pages) {
        page_body = ByteString::formatted(R"HTML(<!DOCTYPE html><title>loading</title><iframe src="{}"></iframe><script>
            const hang = () => {{ while (true); }};
            const waitForServer = () => {{
                const request = new XMLHttpRequest;
                request.open("GET", "/pending", false);
                request.send();
            }};
            const hangFrame = () => {{
                frames[0].postMessage("hang", "*");
                setTimeout(() => history.pushState(null, "", ""), 200);
            }};
            onload = () => {{
                {};
                setTimeout(() => {{ document.title = "ready"; }}, 500);
            }};
        </script>)HTML",
            frame, script);
        auto next = server.url(next_host, "/next"sv);
        auto view = OwnPtr<WebView::HeadlessWebView> { fixture.create_view() };
        load_page(*view, page);
        spin_until("the page's script"sv, [&] { return view->title() == "ready"sv; });

        if (page_leaves_first) {
            view->run_javascript(MUST(String::formatted("location.href = '{}'", server.url("127.0.0.1"sv, "/other"sv))));
            spin_until("the page being left"sv, [&] { return view->traversable().is_being_handed_over(); });
        }
        IGNORE_USE_IN_ESCAPING_LAMBDA URL::URL url_in_ui = next;
        view->on_url_change = [&](auto const& url) { url_in_ui = url; };
        view->load_from_browser_ui(next);
        EXPECT_EQ(url_in_ui, next);
        spin_until("the page's own URL"sv, [&] { return url_in_ui == page; });
        EXPECT_EQ(view->displayed_url(), page);
        EXPECT_EQ(view->url(), page);
        close(move(view));
    }

    // A local file moves a new tab to another process, and takes over only once the time for the next load is up.
    auto local_path = LexicalPath::join(MUST(FileSystem::real_path(fixture.directory())), "page.html"sv).string();
    {
        auto file = MUST(Core::File::open(local_path, Core::File::OpenMode::Write));
        MUST(file->write_until_depleted("<!DOCTYPE html><script>while (true);</script>"sv));
    }
    auto local_page = URL::create_with_file_scheme(local_path).release_value();
    auto new_tab = OwnPtr<WebView::HeadlessWebView> { fixture.create_view() };
    new_tab->load_from_browser_ui(local_page);
    spin_until("the page taking over the tab"sv, [&] { return new_tab->traversable().is_being_handed_over(); });
    auto pids = web_content_pids();
    for (auto pid : pids)
        MUST(Core::System::kill(pid, SIGSTOP));
    IGNORE_USE_IN_ESCAPING_LAMBDA auto url_in_ui = server.url("127.0.0.1"sv, "/next"sv);
    new_tab->on_url_change = [&](auto const& url) {
        EXPECT_NE(url, URL::about_blank());
        url_in_ui = url;
    };
    new_tab->load_from_browser_ui(url_in_ui);
    spin_for_three_seconds();
    for (auto pid : pids)
        (void)Core::System::kill(pid, SIGCONT);
    spin_until("the page"sv, [&] { return new_tab->url() == local_page; });
    spin_until("the page's URL in the new tab"sv, [&] { return url_in_ui == local_page; });
    EXPECT_EQ(new_tab->displayed_url(), local_page);
    close(move(new_tab));

    page_body = "<!DOCTYPE html>";
    auto view = fixture.create_view();
    load_page(*view, page);
    auto requests_before_load = pending_requests;
    view->load_from_browser_ui(pending);
    spin_until("the request to the slow server"sv, [&] { return pending_requests > requests_before_load; });
    spin_for_three_seconds();
    EXPECT_EQ(view->displayed_url(), pending);
}

TEST_CASE(a_load_redirected_to_another_site_gets_the_url_of_the_page_displayed_again)
{
    TestFixture fixture { "TestDisplayedURLOfRedirectedLoad"sv };
    IGNORE_USE_IN_ESCAPING_LAMBDA Vector<ByteString> requests;
    IGNORE_USE_IN_ESCAPING_LAMBDA HashMap<ByteString, ByteString> redirects;
    IGNORE_USE_IN_ESCAPING_LAMBDA ByteString held_redirect;
    Test::PageServer server { [&](StringView path) {
        requests.append(path);
        if (path == "/pending"sv)
            return Test::PageResponse { .hold = true };
        if (auto headers = redirects.get(path); headers.has_value())
            return Test::PageResponse { .status = "302 Found"sv, .headers = headers->view(), .hold = path == held_redirect };
        return Test::PageResponse { .body = "<!DOCTYPE html>"sv };
    } };
    auto page = server.url("localhost"sv, "/page"sv);
    auto entered = server.url("127.0.0.1"sv, "/entered"sv);
    auto set_redirects = [&](std::initializer_list<URL::URL> urls) {
        redirects.clear();
        ByteString from = "/entered";
        for (auto const& url : urls) {
            redirects.set(from, ByteString::formatted("Location: {}\r\n", url));
            from = url.serialize_path().to_byte_string();
        }
    };
    auto other_site = [&](StringView path) { return server.url("localhost"sv, path); };
    auto same_site = [&](StringView path) { return server.url("127.0.0.1"sv, path); };
    auto spin_for = [](AK::Duration duration) {
        auto timer = Core::Timer::create_single_shot(duration, [] { });
        timer->start();
        spin_until("the time"sv, [&] { return !timer->is_active(); });
    };

    auto view = fixture.create_view();
    IGNORE_USE_IN_ESCAPING_LAMBDA Vector<URL::URL> displayed_urls;
    auto enter_url = [&](StringView awaited_path) {
        view->on_url_change = nullptr;
        load_page(*view, page);
        requests.clear();
        displayed_urls.clear();
        view->on_url_change = [&](auto const& url) {
            if (displayed_urls.is_empty() || displayed_urls.last() != url)
                displayed_urls.append(url);
        };
        view->load_from_browser_ui(entered);
        spin_until("the last request"sv, [&] { return requests.contains_slow(awaited_path); });
        EXPECT_EQ(view->displayed_url(), entered);
    };

    set_redirects({ other_site("/pending"sv) });
    enter_url("/pending"sv);
    spin_for(AK::Duration::from_seconds(3));
    EXPECT_EQ(displayed_urls, (Vector { entered, page }));

    set_redirects({ same_site("/pending"sv) });
    enter_url("/pending"sv);
    spin_for(AK::Duration::from_seconds(3));
    EXPECT_EQ(displayed_urls, Vector { entered });

    set_redirects({ other_site("/sign-in"sv), other_site("/signed-in"sv), same_site("/pending"sv) });
    enter_url("/pending"sv);
    spin_for(AK::Duration::from_seconds(3));
    EXPECT_EQ(displayed_urls, Vector { entered });

    held_redirect = "/sign-in";
    set_redirects({ other_site("/sign-in"sv), other_site("/pending"sv) });
    enter_url("/sign-in"sv);
    spin_for(AK::Duration::from_milliseconds(1200));
    EXPECT_EQ(displayed_urls, Vector { entered });
    server.send_held_responses();
    spin_until("the last request"sv, [&] { return requests.contains_slow("/pending"sv); });
    spin_for(AK::Duration::from_milliseconds(1200));
    EXPECT_EQ(displayed_urls, (Vector { entered, page }));

    set_redirects({ other_site("/sign-in"sv), other_site("/pending"sv) });
    enter_url("/sign-in"sv);
    spin_until("the page's own URL"sv, [&] { return view->displayed_url() == page; });
    server.send_held_responses();
    spin_until("the last request"sv, [&] { return requests.contains_slow("/pending"sv); });
    EXPECT_EQ(displayed_urls, (Vector { entered, page }));

    set_redirects({ other_site("/sign-in"sv), same_site("/pending"sv) });
    enter_url("/sign-in"sv);
    spin_until("the page's own URL"sv, [&] { return view->displayed_url() == page; });
    server.send_held_responses();
    spin_until("the last request"sv, [&] { return requests.contains_slow("/pending"sv); });
    EXPECT_EQ(displayed_urls, (Vector { entered, page, entered }));
}

TEST_CASE(a_load_of_an_extension_that_replaces_one_of_the_user_gets_the_url_of_the_page_displayed_again)
{
    TestFixture fixture { "TestDisplayedURLOfReplacedLoad"sv };
    Test::PageServer server { [&](StringView path) {
        return Test::PageResponse { .body = path == "/page"sv ? "<!DOCTYPE html><script>onpagehide = () => { while (true); };</script>"sv : "<!DOCTYPE html>"sv };
    } };
    auto page = server.url("localhost"sv, "/page"sv);
    auto entered = server.url("127.0.0.1"sv, "/entered"sv);
    auto view = OwnPtr<WebView::HeadlessWebView> { fixture.create_view() };
    load_page(*view, page);
    view->run_javascript(MUST(String::formatted("location.href = '{}'", server.url("127.0.0.1"sv, "/other"sv))));
    spin_until("the page being left"sv, [&] { return view->traversable().is_being_handed_over(); });

    IGNORE_USE_IN_ESCAPING_LAMBDA URL::URL url_in_ui = entered;
    view->on_url_change = [&](auto const& url) { url_in_ui = url; };
    view->load_from_browser_ui(entered);
    EXPECT_EQ(url_in_ui, entered);
    view->load_for_extension(server.url("127.0.0.1"sv, "/extension"sv));
    EXPECT_EQ(url_in_ui, page);

    Vector<pid_t> pids;
    WebView::WebContentClient::for_each_client([&](auto& client) {
        pids.append(client.pid());
        return IterationDecision::Continue;
    });
    view = nullptr;
    for (auto pid : pids)
        (void)Core::System::kill(pid, SIGKILL);
}

TEST_CASE(a_single_word_host_offer_needs_both_the_lookup_and_the_matching_commit)
{
    auto host = URL::Parser::basic_parse("http://db/"sv).value();
    WebView::SingleWordHostLookup lookup;
    auto first = lookup.start();
    EXPECT(!lookup.did_resolve(first, host).has_value());
    EXPECT(!lookup.did_commit(false).has_value());
    EXPECT_EQ(lookup.did_commit(true), host);
    EXPECT(!lookup.did_commit(true).has_value());

    auto second = lookup.start();
    EXPECT(!lookup.did_commit(true).has_value());
    EXPECT(!lookup.did_resolve(first, host).has_value());
    EXPECT_EQ(lookup.did_resolve(second, host), host);

    auto third = lookup.start();
    EXPECT(!lookup.did_resolve(third, host).has_value());
    lookup.cancel();
    EXPECT(!lookup.did_commit(true).has_value());
    EXPECT(!lookup.did_resolve(third, host).has_value());
    lookup.start();
    EXPECT(!lookup.did_commit(true).has_value());
}

TEST_CASE(a_stop_ends_a_synchronous_request)
{
    TestFixture fixture { "TestStopDuringSynchronousRequest"sv };
    struct Case {
        bool stop_during_body { false };
        bool connect_devtools { false };
    };
    for (auto const& test_case : { Case {}, Case { .connect_devtools = true }, Case { .stop_during_body = true, .connect_devtools = true } }) {
        IGNORE_USE_IN_ESCAPING_LAMBDA bool waiting = false;
        Test::PageServer server { [&](StringView path) {
            if (path == "/wait"sv) {
                waiting = true;
                if (test_case.stop_during_body)
                    return Test::PageResponse { .body = "partial!"sv, .hold_last_byte = true };
                return Test::PageResponse { .hold = true };
            }
            if (path == "/again"sv)
                return Test::PageResponse { .body = "whole"sv };
            return Test::PageResponse { .body = R"(<!DOCTYPE html>
                <script>
                    const request = new XMLHttpRequest();
                    request.open("GET", "/wait", false);
                    try {
                        request.send();
                        document.title = "sent";
                    } catch (error) {
                        const result = `${error.name} ${request.readyState} ${request.status}`;
                        request.abort();
                        request.open("GET", "/again", false);
                        request.send();
                        document.title = `${result} ${request.responseText}`;
                    }
                </script>)"sv };
        } };
        auto view = fixture.create_view();
        // A page reports the bodies it receives only to DevTools.
        IGNORE_USE_IN_ESCAPING_LAMBDA bool received_part_of_body = false;
        view->on_network_response_body_received = [&](auto, auto const& data) {
            if (StringView { data.bytes() } == "partial"sv)
                received_part_of_body = true;
        };
        if (test_case.connect_devtools)
            view->did_connect_devtools_client();
        auto url = server.url("127.0.0.1"sv, "/page"sv);
        view->load_from_browser_ui(url);
        spin_until("the synchronous request"sv, [&] { return waiting && view->traversable().active_document().creation_url() == url; });
        if (test_case.stop_during_body)
            spin_until("the start of the body"sv, [&] { return received_part_of_body; });
        view->stop_loading();
        spin_until("the end of the request"sv, [&] { return view->title() == "NetworkError 4 0 whole"_utf16; });
        spin_until("the request's cancellation"sv, [&] { return server.held_requests_were_cancelled(); });
    }
}
