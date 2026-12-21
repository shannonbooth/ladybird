/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/LexicalPath.h>
#include <AK/Random.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/SystemTheme.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>
#include <LibWebCommon/HTML/HistoryOperation.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace {

// Neither WebDriver nor the test harness drives this application, so its renderers get no HTTP-like cookie access.
class TestApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(TestApplication)

public:
    explicit TestApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void create_platform_options(WebView::BrowserOptions& browser_options, WebView::RequestServerOptions&, WebView::WebContentOptions& web_content_options) override
    {
        browser_options.headless_mode = WebView::HeadlessMode::Test;
        browser_options.disable_sql_database = WebView::DisableSQLDatabase::Yes;
        web_content_options.is_test_mode = WebView::IsTestMode::No;
    }
};

Web::HTML::NavigationSourceSnapshot source_snapshot_of(WebView::CanonicalDocument const& document)
{
    auto source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
    source_snapshot_params.fetch_client = Web::HTML::SerializedEnvironmentSettingsObject {
        .id = document.relevant_global_object().relevant_settings_object().id(),
        .environment = { .creation_url = URL::about_blank(), .top_level_creation_url = URL::about_blank(), .top_level_origin = document.origin() },
        .api_base_url = URL::about_blank(),
        .origin = document.origin(),
        .has_cross_site_ancestor = false,
        .is_part_of_the_browser = false,
        .policy_container = {},
        .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No,
        .prohibits_mixed_security_contexts = Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts,
        .agent_cluster_id = {},
        .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
        .time_origin = 0,
        .global = Web::HTML::SerializedWindow {
            .associated_document = { .url = URL::about_blank(), .site_for_cookies = document.origin(), .relevant_settings_object_is_secure_context = false, .relevant_settings_object_policy_container = {} },
            .navigable_is_top_level = true,
        },
    };
    return source_snapshot_params;
}

Web::HTML::NavigationStartRequest start_request_from(WebView::CanonicalDocument const& document)
{
    Web::HTML::NavigationStartRequest request {
        .document_resource = {},
        .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
        .initiator_origin = document.origin(),
        .initiator_base_url = {},
        .source_snapshot_params = source_snapshot_of(document),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
    };
    // NB: The renderer behind the stub knows nothing of the navigation, so it is not asked whether unloading is canceled.
    request.checked_if_unloading_is_canceled = true;
    return request;
}

Utf16String new_navigation_id()
{
    auto uuid = generate_random_uuid();
    return Utf16String::from_utf8_without_validation(uuid.bytes());
}

// https://w3c.github.io/FileAPI/#unicodeBlobURL
// A blob URL as "generate a new blob URL" makes one for an environment of origin, as LibWeb serializes an opaque one.
Utf16String new_blob_url_of(URL::Origin const& origin)
{
    auto serialized = origin.serialize();
    if (serialized == "null"sv)
        serialized = "ladybird"_string;
    return Utf16String::formatted("blob:{}/{}", serialized, generate_random_uuid());
}

Web::FileAPI::SerializedBlobURLEntry html_blob_entry(URL::Origin claimed_origin)
{
    auto body = "<!DOCTYPE html>blob"sv;
    auto data = MUST(Core::AnonymousBuffer::create_with_size(body.length()));
    body.bytes().copy_to(Bytes { data.data<u8>(), data.size() });
    return {
        .object = Web::FileAPI::SerializedBlobURLEntry::Blob { .token = 0, .type = "text/html"_string, .data = move(data) },
        .origin = move(claimed_origin),
        .environment_policy_container = {},
    };
}

// The blob URL with the entry the renderer puts on it: the token of the entry it names, and the origin it claims.
URL::URL blob_url_claiming_origin(Utf16String const& url, URL::BlobURLEntry::Token token, URL::Origin claimed_origin)
{
    auto parsed_url = URL::Parser::basic_parse(url.to_utf8()).release_value();
    parsed_url.set_blob_url_entry(URL::BlobURLEntry {
        .object = URL::BlobURLEntry::Blob { .token = token, .object = nullptr },
        .environment = { .origin = move(claimed_origin) },
    });
    return parsed_url;
}

// Runs the event loop until the condition holds, or fails after a while.
void spin_until(StringView what, Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || condition(); });
    if (timed_out) {
        warnln("FAIL: timed out waiting until {}", what);
        VERIFY_NOT_REACHED();
    }
}

}

// A navigation's initiator origin is its source document's origin. The UI process holds every document's origin, and
// a renderer names a source document for every navigation it starts, so a navigation takes its source document's origin
// whatever origin the renderer claims, and a navigation that names no source document is refused.

TEST_CASE(renderer_origin_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererOriginClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto start_navigation = [&](URL::Origin initiator_origin, Web::HTML::NavigationSourceSnapshot source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document(), URL::URL url = URL::about_blank()) {
        auto uuid = generate_random_uuid();
        auto navigation_id = Utf16String::from_utf8_without_validation(uuid.bytes());
        Web::HTML::NavigationStartRequest request {
            .document_resource = {},
            .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
            .initiator_origin = move(initiator_origin),
            .initiator_base_url = {},
            .source_snapshot_params = move(source_snapshot_params),
            .target_snapshot_params = {},
            .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
            .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
        };
        stub.did_request_navigation_start(page_id, traversable.id(), url, navigation_id, move(request));
        return traversable.navigation_with_id(navigation_id);
    };

    // An about:blank document takes its initiator origin, so a victim's would give the renderer a document of its origin.
    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    VERIFY(!start_navigation(victim_origin));

    // So would the origin of a document the UI process already holds.
    VERIFY(!start_navigation(traversable.active_document().origin()));

    // A navigation without a source document is one from the browser's UI, which the renderer does not start.
    VERIFY(!start_navigation(URL::Origin::create_opaque()));

    // A navigation that names its source document starts as that document's origin, not the one the renderer claims.
    auto const& document = traversable.active_document();
    auto navigation = start_navigation(victim_origin, source_snapshot_of(document), URL::Parser::basic_parse("http://a.test/"sv).release_value());
    VERIFY(navigation);
    auto const* checking = navigation->state.get_pointer<WebView::CanonicalNavigation::CheckingIfUnloadingIsCanceled>();
    VERIFY(checking);
    VERIFY(checking->start_request.initiator_origin == document.origin());

    outln("PASS: renderers cannot start a navigation as another origin");
}

TEST_CASE(renderer_download_permission_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererDownloadPermissionClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();
    auto const& document = traversable.active_document();
    VERIFY(document.allows_downloading());

    auto source_snapshot_params = source_snapshot_of(document);
    source_snapshot_params.allows_downloading = false;

    auto uuid = generate_random_uuid();
    auto navigation_id = Utf16String::from_utf8_without_validation(uuid.bytes());
    auto url = URL::Parser::basic_parse("http://a.test/"sv).release_value();
    Web::HTML::NavigationStartRequest request {
        .document_resource = {},
        .request_referrer_policy = Web::ReferrerPolicy::ReferrerPolicy::EmptyString,
        .initiator_origin = document.origin(),
        .initiator_base_url = {},
        .source_snapshot_params = move(source_snapshot_params),
        .target_snapshot_params = {},
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
        .user_involvement = Web::HTML::UserNavigationInvolvement::None,
    };
    stub.did_request_navigation_start(page_id, traversable.id(), url, navigation_id, move(request));

    auto navigation = traversable.navigation_with_id(navigation_id);
    VERIFY(navigation);
    auto const* checking = navigation->state.get_pointer<WebView::CanonicalNavigation::CheckingIfUnloadingIsCanceled>();
    VERIFY(checking);
    VERIFY(checking->start_request.source_snapshot_params.allows_downloading);

    outln("PASS: renderers cannot say whether a navigation's source allows downloading");
}

// The process running a javascript: URL navigation reports the new document's history entry, whose initiator origin
// need only pass the same origin-domain check against the active document's origin. That check compares only the nonce
// of an opaque origin, so the new document takes the UI process's record of the active document's origin, not the
// type or precursor that the renderer claims. Likewise, its entry takes the UI process's record of the URL of the entry
// it replaces.
TEST_CASE(renderer_javascript_url_initiator_origin_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererJavaScriptURLOriginClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto active_origin = traversable.active_document().origin();
    VERIFY(active_origin.is_opaque());
    VERIFY(!active_origin.is_file_origin());
    VERIFY(!active_origin.precursor_origin().has_value());

    auto uuid = generate_random_uuid();
    auto navigation_id = Utf16String::from_utf8_without_validation(uuid.bytes());
    stub.did_request_navigation_start(page_id, traversable.id(), URL::Parser::basic_parse("javascript:void(0)"sv).release_value(), navigation_id, {});
    auto navigation = traversable.navigation_with_id(navigation_id);
    VERIFY(navigation);
    VERIFY(navigation->state.has<WebView::CanonicalNavigation::EvaluatingJavaScriptURL>());

    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    URL::Origin forged_origin { URL::Origin::OpaqueData {
        .nonce = active_origin.opaque_data().nonce,
        .type = URL::Origin::OpaqueData::Type::File,
        .precursor = victim_origin.tuple(),
    } };

    // The new document's entry has the URL of the entry it replaces, which the renderer reports with an entry of its
    // own, as a blob URL of the victim's.
    Web::HTML::PendingSessionHistoryEntryDescriptor history_entry;
    history_entry.url = blob_url_claiming_origin(new_blob_url_of(victim_origin), 0, active_origin);
    history_entry.document_state.id = { .namespace_id = 0xfeed0000, .local_id = 1 };
    history_entry.document_state.initiator_origin = forged_origin;
    history_entry.document_state.origin = forged_origin;
    Web::HTML::CrossProcessId document_id { .namespace_id = 0xfeed0000, .local_id = 2 };
    Web::HTML::CrossProcessId operation_id { .namespace_id = 0xfeed0000, .local_id = 3 };

    stub.request_history_operation(page_id, operation_id,
        Web::FinalizeCrossDocumentNavigationHistoryOperationParameters {
            .navigable_id = traversable.id(),
            .history_entry = move(history_entry),
            .navigation_id = navigation_id,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .environment_id = {},
            .document_id = document_id,
        });

    // NB: The populated document becomes navigable's active document when historyEntry is activated, which this test
    //     does not wait for.
    VERIFY(navigation->history_entry);
    VERIFY(navigation->history_entry->url == traversable.active_document_url());
    VERIFY(!navigation->history_entry->url.blob_url_entry().has_value());
    auto const& document_state = *navigation->history_entry->document_state;
    VERIFY(document_state.populated_document);
    VERIFY(document_state.populated_document->id() == document_id);
    for (auto const& origin : { document_state.populated_document->origin(), *document_state.origin, *document_state.initiator_origin }) {
        VERIFY(!origin.is_file_origin());
        VERIFY(!origin.precursor_origin().has_value());
        VERIFY(origin.is_same_origin(active_origin));
    }

    outln("PASS: renderers cannot give a javascript: URL's document another type or precursor of its origin, nor another URL");
}

// A blob URL that a renderer sends carries an entry, whose origin is the URL's origin and the origin of a document
// created from it. That entry is only the renderer's claim: the token names an entry in the UI process's blob URL
// store, and the store records the origin of the environment that added it. A renderer that adds an entry and then
// navigates to it, naming a victim's origin on the URL, must get a document of its own origin.
TEST_CASE(renderer_blob_url_entry_origin_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererBlobURLEntryOriginClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto const& document = traversable.active_document();
    auto document_id = document.id();
    auto document_origin = document.origin();
    auto environment_id = document.relevant_global_object().relevant_settings_object().id();
    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();

    auto blob_url = new_blob_url_of(document_origin);
    auto token = stub.did_add_blob_url_entry(page_id, environment_id, blob_url, html_blob_entry(victim_origin)).token();
    VERIFY(token != 0);
    auto stored_entry = view->page().client().session().blob_url_store->resolve(blob_url, token);
    VERIFY(stored_entry.has_value());
    VERIFY(stored_entry->origin.is_same_origin(document_origin));

    auto navigation_id = new_navigation_id();
    stub.did_request_navigation_start(page_id, traversable.id(), blob_url_claiming_origin(blob_url, token, victim_origin), navigation_id, start_request_from(document));
    auto navigation = traversable.navigation_with_id(navigation_id);
    VERIFY(navigation);

    spin_until("the blob URL's document is active"sv, [&] { return traversable.active_document().id() != document_id; });
    auto const& blob_document = traversable.active_document();
    VERIFY(traversable.active_document_url().serialize() == blob_url.to_utf8());
    VERIFY(blob_document.origin().is_same_origin(document_origin));
    VERIFY(!blob_document.origin().is_same_origin(victim_origin));

    outln("PASS: renderers cannot give a blob URL's document another origin than the entry's");
}

// https://w3c.github.io/FileAPI/#unicodeBlobURL
TEST_CASE(blob_urls_of_new_entries)
{
    auto origin = URL::Parser::basic_parse("https://a.test:8080/"sv)->origin();
    auto uuid = "0e2c6c0e-4c55-4c1b-9a43-6c8d0f1c5e2b"sv;
    auto is_url_of_new_entry = [&](StringView url, URL::Origin const& origin) {
        return WebView::BlobURLStore::is_url_of_new_entry(Utf16String::from_utf8(url), origin);
    };

    EXPECT(is_url_of_new_entry(ByteString::formatted("blob:https://a.test:8080/{}", uuid), origin));
    EXPECT(!is_url_of_new_entry(ByteString::formatted("blob:https://a.test/{}", uuid), origin));
    EXPECT(!is_url_of_new_entry(ByteString::formatted("blob:https://b.test:8080/{}", uuid), origin));
    EXPECT(!is_url_of_new_entry(ByteString::formatted("blob:https://a.test:8080/{}#fragment", uuid), origin));
    EXPECT(!is_url_of_new_entry(ByteString::formatted("blob:https://a.test:8080/{}/", uuid), origin));
    EXPECT(!is_url_of_new_entry("blob:https://a.test:8080/0E2C6C0E-4C55-4C1B-9A43-6C8D0F1C5E2B"sv, origin));
    EXPECT(!is_url_of_new_entry("blob:https://a.test:8080/0e2c6c0e04c5504c1b09a4306c8d0f1c5e2b"sv, origin));
    EXPECT(!is_url_of_new_entry("blob:https://a.test:8080/entry"sv, origin));

    // An opaque origin serializes as "null", which "generate a new blob URL" replaces with an implementation-defined
    // value.
    auto opaque_origin = URL::Origin::create_opaque();
    EXPECT(is_url_of_new_entry(ByteString::formatted("blob:ladybird/{}", uuid), opaque_origin));
    EXPECT(!is_url_of_new_entry(ByteString::formatted("blob:null/{}", uuid), opaque_origin));
    EXPECT(!is_url_of_new_entry(ByteString::formatted("blob:https://a.test:8080/{}", uuid), opaque_origin));
}

// The UI process gives a blob URL entry the origin of the environment adding it, but the renderer generates the URL,
// which names an origin too. A blob URL that "generate a new blob URL" could not have made for that origin is one only a
// misbehaving renderer adds.
TEST_CASE(renderer_blob_url_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererBlobURLClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto const& document = view->traversable().active_document();
    auto environment_id = document.relevant_global_object().relevant_settings_object().id();
    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    auto& blob_url_store = *view->page().client().session().blob_url_store;

    Optional<WebView::ViewImplementation::WebContentCrashReason> crash_reason;
    view->on_web_content_crashed = [&](auto reason) { crash_reason = reason; };

    // The entry would have the document's origin, but its URL would say it has the victim's.
    auto victim_blob_url = new_blob_url_of(victim_origin);
    auto token = stub.did_add_blob_url_entry(page_id, environment_id, victim_blob_url, html_blob_entry(victim_origin)).token();
    EXPECT_EQ(token, 0u);
    EXPECT(!blob_url_store.resolve(victim_blob_url, {}).has_value());

    spin_until("the renderer is terminated"sv, [&] { return crash_reason.has_value(); });
    EXPECT(crash_reason == WebView::ViewImplementation::WebContentCrashReason::RejectedIPC);

    outln("PASS: renderers cannot add a blob URL that names another origin than its environment's");
}

// A document's process reports the URL that the URL and history update steps give it, which the UI process accepts if
// it is of the document's origin. The origin of a blob URL is that of its entry, which the renderer puts on the URL, so
// it could make the URL of any origin's blob seem to be of its document's origin.
TEST_CASE(renderer_same_document_blob_url_claims)
{
    Test::HeadlessTestEnvironment environment { "TestRendererSameDocumentBlobURLClaims"sv };

    auto app = TRY_OR_FAIL(environment.create_application<TestApplication>());

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY_OR_FAIL(Gfx::load_system_theme(theme_path.string()));

    auto view = WebView::HeadlessWebView::create(theme, { 800, 600 });
    auto& stub = static_cast<WebContentClientStub&>(view->page().client());
    auto page_id = view->page().id();
    auto& traversable = view->traversable();

    auto const& document = traversable.active_document();
    auto victim_origin = URL::Parser::basic_parse("https://victim.example/"sv)->origin();
    auto victim_blob_url = new_blob_url_of(victim_origin);
    auto active_entry = traversable.active_session_history_entry();
    VERIFY(active_entry);

    Web::HTML::CrossProcessId operation_id { .namespace_id = 0xfeed0000, .local_id = 1 };
    stub.request_history_operation(page_id, operation_id,
        Web::FinalizeSameDocumentNavigationHistoryOperationParameters {
            .navigable_id = traversable.id(),
            .document_id = document.id(),
            .target_entry = {
                .url = blob_url_claiming_origin(victim_blob_url, 0, document.origin()),
                .document_state_id = active_entry->document_state->id,
                .classic_history_api_state = {},
                .navigation_api_state = {},
                .navigation_api_key = new_navigation_id(),
                .navigation_api_id = new_navigation_id(),
                .scroll_restoration_mode = Web::HTML::ScrollRestorationMode::Auto,
                .scroll_position_data = {},
                .directive_state_id = {},
                .directive_state_value = {},
            },
            .entry_to_replace = active_entry->identity(),
            .previous_entry_persisted_state = {},
            .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
            .user_involvement = Web::HTML::UserNavigationInvolvement::None,
            .kind = Web::SameDocumentNavigationKind::URLAndHistoryUpdate,
        });

    auto has_victim_blob_url = [&](WebView::CanonicalSessionHistoryEntry const& entry) {
        return entry.url.serialize() == victim_blob_url.to_utf8();
    };
    VERIFY(!any_of(traversable.queued_same_document_session_history_entries(traversable), [&](auto const& entry) { return has_victim_blob_url(*entry); }));
    bool settled = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(500), [&] { settled = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return settled; });
    VERIFY(!has_victim_blob_url(*traversable.active_session_history_entry()));

    outln("PASS: renderers cannot give a document the blob URL of another origin");
}
