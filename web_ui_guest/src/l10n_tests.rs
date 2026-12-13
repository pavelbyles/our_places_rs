//! Spec 108 FR-3, FR-5, FR-6 and FR-19: the `/{locale}` layer, the entry
//! redirect, translated API errors, and source scans that keep guest URLs
//! localized.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::http_client::{AuthenticatedClient, TokenProvider};
use common::locale::SupportedLocale::{self, En, Es, Fr};
use reqwest::StatusCode;
use tokio::net::TcpListener;
use topcoat::context::Cx;
use topcoat::cookie::CookieLayer;
use topcoat::l10n::locale;
use topcoat::router::{Method, Router, page};
use topcoat::session::{SessionTokenStore, cookie::CookieTokenStore};
use topcoat::view::{View, view};
use web_client::{TopcoatApiClient, jwt::ServiceJwt};
use wiremock::MockServer;

use crate::entry::{EntryRedirect, cookie_value, is_redirectable, resolve_entry_locale};
use crate::l10n::{active, error_text, locale_layer};

// ---- Locale precedence -------------------------------------------------

#[test]
fn the_profile_wins_then_the_cookie_then_the_browser_then_english() {
    let browser_fr = [locale!("fr-CA")];
    assert_eq!(resolve_entry_locale(Some(Es), Some("fr"), &browser_fr), Es);
    assert_eq!(resolve_entry_locale(None, Some("es"), &browser_fr), Es);
    assert_eq!(resolve_entry_locale(None, None, &browser_fr), Fr);
    assert_eq!(resolve_entry_locale(None, None, &[locale!("es-MX")]), Es);
    assert_eq!(resolve_entry_locale(None, None, &[locale!("de")]), En);
    assert_eq!(resolve_entry_locale(None, None, &[]), En);
}

#[test]
fn an_invalid_cookie_is_ignored() {
    for cookie in ["xx", "EN", "es-MX", "<script>", ""] {
        assert_eq!(
            resolve_entry_locale(None, Some(cookie), &[locale!("fr")]),
            Fr,
            "{cookie:?}"
        );
    }
}

#[test]
fn the_locale_cookie_is_found_among_others() {
    let one = ["a=1; op_locale=es; b=2"];
    assert_eq!(cookie_value(one.into_iter(), "op_locale"), Some("es"));
    let split = ["a=1", "op_locale=\"fr\""];
    assert_eq!(cookie_value(split.into_iter(), "op_locale"), Some("fr"));
    let lookalike = ["xop_locale=es; op_localex=fr"];
    assert_eq!(cookie_value(lookalike.into_iter(), "op_locale"), None);
}

#[test]
fn only_unmatched_gets_with_no_language_tag_are_redirected() {
    assert!(is_redirectable(&Method::GET, "/"));
    assert!(is_redirectable(&Method::GET, "/listings/villa"));
    assert!(is_redirectable(&Method::HEAD, "/bookings"));
    assert!(!is_redirectable(&Method::POST, "/listings"));
    assert!(!is_redirectable(&Method::GET, "/de/listings"));
    assert!(!is_redirectable(&Method::GET, "/en/nothing-here"));
    assert!(!is_redirectable(&Method::GET, "/es-MX"));
}

// ---- Translated API errors ---------------------------------------------

#[test]
fn shared_error_codes_are_translated_and_others_fall_back_by_language() {
    let en = Cx::new().with(locale!("en"));
    let es = Cx::new().with(locale!("es"));
    let fr = Cx::new().with(locale!("fr"));
    assert!(error_text(&fr, Some("HTTP_503"), "busy").starts_with("Ce service"));
    assert!(error_text(&es, Some("HTTP_429"), "slow down").starts_with("Demasiados"));
    assert_eq!(
        error_text(&en, Some("ODD_CODE"), "The API's own words."),
        "The API's own words.",
        "English keeps the backend's detail"
    );
    let generic = error_text(&es, Some("ODD_CODE"), "The API's own words.");
    assert!(generic.starts_with("Algo salió mal"), "{generic}");
    assert!(!generic.contains("API"), "no English leaks into es");
}

// ---- Router: the layer and the redirect --------------------------------

struct FixedIdToken;

#[async_trait::async_trait]
impl TokenProvider for FixedIdToken {
    async fn get_token(&self, _audience: &str) -> anyhow::Result<String> {
        Ok("service-id-token".to_string())
    }
}

#[page("/{locale}/probe")]
async fn localized_probe(cx: &Cx) -> topcoat::Result<impl View> {
    Ok(view! { "locale=" (active(cx).code()) })
}

#[page("/agnostic")]
async fn unprefixed_probe(cx: &Cx) -> topcoat::Result<impl View> {
    Ok(view! { "served as is: " (web_ui_common::l10n::plain(cx, crate::l10n::t!(error_generic))) })
}

async fn serve() -> Result<(String, MockServer), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let client = TopcoatApiClient::new(
        AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
        api.uri(),
        api.uri(),
        api.uri(),
    );
    let router = Router::builder()
        .page(localized_probe)
        .page(unprefixed_probe)
        .layer(locale_layer)
        .layer(web_ui_common::l10n::PinLocale::new(En))
        .layer(EntryRedirect)
        .layer(CookieLayer::new())
        .with(SessionTokenStore::new(
            CookieTokenStore::new().name("op_guest_session"),
        ))
        .with(client)
        .with(ServiceJwt::from_secret("test-jwt-secret-for-guest-tests")?)
        .build();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = topcoat::serve(listener, router).await;
    });
    Ok((format!("http://{addr}"), api))
}

pub(crate) fn no_redirects() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

pub(crate) fn location(res: &reqwest::Response) -> Option<String> {
    res.headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

#[tokio::test]
async fn each_supported_prefix_renders_in_its_language() -> Result<(), Box<dyn std::error::Error>> {
    let (base, _api) = serve().await?;
    for locale in SupportedLocale::ALL {
        let res = no_redirects()?
            .get(format!("{base}/{}/probe", locale.code()))
            // A preference never moves a prefixed URL.
            .header("cookie", "op_locale=fr")
            .header("accept-language", "es")
            .send()
            .await?;
        assert_eq!(res.status(), StatusCode::OK, "{locale}");
        assert_eq!(res.text().await?, format!("locale={}", locale.code()));
    }
    Ok(())
}

#[tokio::test]
async fn unsupported_prefixes_are_not_found() -> Result<(), Box<dyn std::error::Error>> {
    let (base, _api) = serve().await?;
    for path in ["/de/probe", "/EN/probe", "/es-MX/probe", "/xx/probe"] {
        let res = no_redirects()?.get(format!("{base}{path}")).send().await?;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn unprefixed_gets_redirect_by_cookie_then_browser() -> Result<(), Box<dyn std::error::Error>>
{
    let (base, _api) = serve().await?;
    let client = no_redirects()?;

    let by_cookie = client
        .get(format!("{base}/probe?x=1&y=2"))
        .header("cookie", "op_locale=fr")
        .header("accept-language", "es")
        .send()
        .await?;
    assert_eq!(by_cookie.status(), StatusCode::FOUND);
    assert_eq!(location(&by_cookie).as_deref(), Some("/fr/probe?x=1&y=2"));
    let vary = by_cookie
        .headers()
        .get(reqwest::header::VARY)
        .and_then(|v| v.to_str().ok());
    assert_eq!(vary, Some("Cookie, Accept-Language"));
    let cache = by_cookie
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok());
    assert_eq!(cache, Some("private, no-store"));

    let by_browser = client
        .get(format!("{base}/probe"))
        .header("accept-language", "es-MX,es;q=0.9,en;q=0.5")
        .send()
        .await?;
    assert_eq!(location(&by_browser).as_deref(), Some("/es/probe"));

    let root = client.get(format!("{base}/")).send().await?;
    assert_eq!(root.status(), StatusCode::FOUND);
    assert_eq!(
        location(&root).as_deref(),
        Some("/en"),
        "English by default"
    );

    let head = client.head(format!("{base}/probe")).send().await?;
    assert_eq!(head.status(), StatusCode::FOUND);
    Ok(())
}

/// A well-formed session token: 32 bytes, padded base64url.
pub(crate) const SESSION_TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

/// A verified guest account whose saved language is `saved`.
pub(crate) fn user(id: uuid::Uuid, saved: Option<&str>) -> common::models::UserResponse {
    let now = chrono::Utc::now();
    common::models::UserResponse {
        id,
        email: "guest@example.com".to_string(),
        first_name: "Guest".to_string(),
        last_name: "User".to_string(),
        phone_number: None,
        is_active: true,
        is_verified: true,
        verification_code: None,
        created_at: now,
        updated_at: now,
        attributes: serde_json::json!({}),
        roles: vec!["guest".to_string()],
        slug: "guest-user".to_string(),
        default_currency: "USD".to_string(),
        preferred_locale: saved.map(str::to_string),
        deleted_at: None,
    }
}

/// Mocks a signed-in guest whose saved language is `saved`.
pub(crate) async fn sign_in(api: &MockServer, saved: Option<&str>) -> uuid::Uuid {
    use wiremock::matchers::{method, path, path_regex};
    use wiremock::{Mock, ResponseTemplate};
    let user_id = uuid::Uuid::new_v4();
    let now = chrono::Utc::now();
    let session = common::models::SessionResponse {
        token_hash: "tok".to_string(),
        user_id,
        email: "guest@example.com".to_string(),
        name: "Guest".to_string(),
        role: "guest".to_string(),
        namespace: "guest".to_string(),
        created_at: now,
        last_accessed_at: now,
        expires_at: now.timestamp() + 3600,
    };
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/sessions/[0-9a-f]+$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(session))
        .mount(api)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/users/user/{user_id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(user(user_id, saved)))
        .mount(api)
        .await;
    user_id
}

#[tokio::test]
async fn a_signed_in_guests_saved_language_beats_the_browser()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, api) = serve().await?;
    sign_in(&api, Some("es")).await;
    let res = no_redirects()?
        .get(format!("{base}/probe"))
        .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
        .header("accept-language", "fr")
        .send()
        .await?;
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(location(&res).as_deref(), Some("/es/probe"));
    Ok(())
}

/// The remembered cookie mirrors the profile (set at sign-in and on every
/// switch), so with one present an unmatched URL costs no user_api call:
/// a stream of 404s cannot be turned into profile lookups.
#[tokio::test]
async fn a_remembered_language_skips_the_profile_lookup() -> Result<(), Box<dyn std::error::Error>>
{
    use wiremock::matchers::{method, path_regex};
    use wiremock::{Mock, ResponseTemplate};
    let (base, api) = serve().await?;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/v1/users/user/"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&api)
        .await;
    for _ in 0..3 {
        let res = no_redirects()?
            .get(format!("{base}/probe"))
            .header(
                "cookie",
                format!("__Host-op_guest_session={SESSION_TOKEN}; op_locale=fr"),
            )
            .send()
            .await?;
        assert_eq!(location(&res).as_deref(), Some("/fr/probe"));
    }
    api.verify().await;
    Ok(())
}

#[tokio::test]
async fn a_guest_with_no_saved_language_falls_through_to_the_cookie()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, api) = serve().await?;
    sign_in(&api, None).await;
    let res = no_redirects()?
        .get(format!("{base}/probe"))
        .header(
            "cookie",
            format!("__Host-op_guest_session={SESSION_TOKEN}; op_locale=fr"),
        )
        .send()
        .await?;
    assert_eq!(location(&res).as_deref(), Some("/fr/probe"));
    Ok(())
}

#[tokio::test]
async fn following_the_redirect_lands_on_the_localized_page()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, _api) = serve().await?;
    let res = reqwest::Client::new()
        .get(format!("{base}/probe"))
        .header("accept-language", "fr")
        .send()
        .await?;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.text().await?, "locale=fr");
    Ok(())
}

#[tokio::test]
async fn routes_that_stay_unprefixed_are_never_redirected() -> Result<(), Box<dyn std::error::Error>>
{
    let (base, _api) = serve().await?;
    let res = no_redirects()?
        .get(format!("{base}/agnostic"))
        .header("cookie", "op_locale=fr")
        .header("accept-language", "fr")
        .send()
        .await?;
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.text().await?;
    assert!(
        body.contains("served as is: Something went wrong"),
        "English text, never a bare key: {body}"
    );
    Ok(())
}

#[tokio::test]
async fn posts_language_tags_and_hostile_paths_are_not_redirected_off_site()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, _api) = serve().await?;
    let client = no_redirects()?;
    let post = client.post(format!("{base}/probe")).send().await?;
    assert_eq!(
        post.status(),
        StatusCode::NOT_FOUND,
        "a POST is never redirected"
    );

    let tagged = client.get(format!("{base}/de/whatever")).send().await?;
    assert_eq!(
        tagged.status(),
        StatusCode::NOT_FOUND,
        "/de/x is not /en/de/x"
    );

    let hostile = client.get(format!("{base}//evil.example/x")).send().await?;
    if hostile.status() == StatusCode::FOUND {
        let to = location(&hostile).unwrap_or_default();
        assert!(to.starts_with("/en/"), "stays on this site: {to:?}");
    }
    Ok(())
}

// ---- Source scans ------------------------------------------------------

/// Top-level guest pages: a string literal starting with one of these is a
/// guest URL and must be localized.
const GUEST_SEGMENTS: [&str; 17] = [
    "listings",
    "bookings",
    "requests",
    "checkout",
    "login",
    "register",
    "verify",
    "profile",
    "reviews",
    "about",
    "terms",
    "cancellation-policy",
    "privacy-policy",
    "house-rules",
    "b",
    "auth",
    "reset-password",
];

/// Guest-facing `web_ui_common` files the scan also covers.
const COMMON_GUEST_FILES: [&str; 12] = [
    "shell_guest.rs",
    "components/domain/listing_card.rs",
    "components/domain/villa_card.rs",
    "components/domain/listing_detail.rs",
    "components/domain/currency_selector.rs",
    "components/domain/price_breakdown.rs",
    "components/domain/google_sign_in_button.rs",
    "components/domain/connected_accounts.rs",
    "components/date_range_calendar.rs",
    "components/steps.rs",
    "components/toast.rs",
    "components/chat.rs",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The production part of a source file: everything before its first
/// `#[cfg(test)]`, and nothing from `*_tests.rs` files.
fn production_source(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if name.ends_with("_tests.rs") || name == "tests.rs" {
        return String::new();
    }
    without_tests(&std::fs::read_to_string(path).unwrap_or_default())
}

/// `text` up to its first inline `#[cfg(test)]` item (`mod tests { … }`).
/// A `#[cfg(test)] mod x;` declaration, which may come first in a file,
/// is dropped and the scan carries on past it.
fn without_tests(text: &str) -> String {
    let mut kept = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim() != "#[cfg(test)]" {
            kept.push(line);
            continue;
        }
        // Skip the item's other attributes (`#[path = …]`).
        while lines
            .next_if(|l| l.trim_start().starts_with("#["))
            .is_some()
        {}
        match lines.next() {
            Some(decl) if decl.trim_end().ends_with(';') => {}
            _ => break,
        }
    }
    kept.join("\n")
}

#[test]
fn the_scan_reads_past_test_module_declarations() {
    let src = "#[cfg(test)]\n#[path = \"x_tests.rs\"]\nmod x_tests;\nlet a = 1;\n#[cfg(test)]\nmod tests {\n    let b = 2;\n}\n";
    let kept = without_tests(src);
    assert!(kept.contains("let a = 1;"), "{kept}");
    assert!(!kept.contains("let b = 2;"), "{kept}");
    assert!(!kept.contains("mod x_tests"), "{kept}");
}

/// `(line number, line)` for each line with an unprefixed guest URL literal.
fn unprefixed_urls(source: &str) -> Vec<(usize, String)> {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("#[page(")
                && !trimmed.starts_with("#[route(")
                && !trimmed.starts_with("//")
                && !line.contains("calendar.ics")
                // A deliberate unprefixed URL, left for the entry redirect.
                && !line.contains("// l10n-allow")
                // A link to a page not yet under `/{locale}` (checked by
                // `deferred_links_point_at_pages_not_yet_localized`).
                && !line.contains("// l10n-later")
        })
        .filter(|(_, line)| {
            line.match_indices("\"/").any(|(at, _)| {
                // `path(cx, "/listings")` is how a guest URL gets its prefix;
                // the shell's `shell.href("/listings")` does the same.
                let before = &line[..at];
                if before.ends_with("path(cx, ")
                    || before.ends_with("path(cx, &format!(")
                    || before.ends_with("shell.href(")
                {
                    return false;
                }
                let rest = &line[at + 2..];
                let segment: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                    .collect();
                let after = rest[segment.len()..].chars().next();
                GUEST_SEGMENTS.contains(&segment.as_str())
                    && after.is_none_or(|c| matches!(c, '/' | '?' | '"' | '{' | '#'))
            })
        })
        .map(|(n, line)| (n + 1, line.trim().to_string()))
        .collect()
}

fn scanned_files() -> Vec<(String, PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    let mut named: Vec<(String, PathBuf)> = files
        .into_iter()
        .filter_map(|p| {
            let rel = p.strip_prefix(root).ok()?.to_string_lossy().into_owned();
            Some((rel, p))
        })
        .collect();
    let common = root.join("../web_ui_common/src");
    named.extend(
        COMMON_GUEST_FILES
            .iter()
            .map(|f| (format!("web_ui_common/src/{f}"), common.join(f))),
    );
    named
}

#[test]
fn no_unprefixed_internal_urls() {
    let offenders: Vec<String> = scanned_files()
        .into_iter()
        .flat_map(|(name, path)| {
            unprefixed_urls(&production_source(&path))
                .into_iter()
                .map(move |(n, line)| format!("{name}:{n}: {line}"))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "guest URLs must carry the locale prefix (use href!(…, locale: …) or l10n::path):\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_scan_catches_unprefixed_urls_and_ignores_others() {
    let flagged = unprefixed_urls(
        r#"<a href="/listings">
let u = format!("/bookings/{id}");
see_other("/login?redirect=x")
"#,
    );
    assert_eq!(flagged.len(), 3, "{flagged:?}");
    let ignored = unprefixed_urls(
        r#"#[page("/{locale}/listings")]
<a href="/currency/USD">
<a href="/logout">
let feed = "/listings/{slug}/calendar.ics";
<a href="/listingsx">
<a href=(path(cx, "/listings"))>
let u = crate::l10n::path(cx, &format!("/listings/{slug}/quote"));
// see "/bookings"
Err(see_other("/login").into()) // l10n-allow
"#,
    );
    assert!(ignored.is_empty(), "{ignored:?}");
}

/// Every route path in production guest source, from `#[page(…)]` and
/// `#[route(…)]` attributes.
fn route_paths() -> Vec<String> {
    scanned_files()
        .into_iter()
        .filter(|(name, _)| name.starts_with("src/"))
        .flat_map(|(_, path)| {
            production_source(&path)
                .lines()
                .filter_map(|line| {
                    let t = line.trim_start();
                    let rest = t
                        .strip_prefix("#[page(")
                        .or_else(|| t.strip_prefix("#[route("))?;
                    let start = rest.find('"')? + 1;
                    let end = rest[start..].find('"')? + start;
                    Some(rest[start..end].to_string())
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// An unprefixed route whose first segment looked like a language would be
/// a 404 instead of being redirected (spec 108 FR-5).
#[test]
fn unprefixed_routes_are_not_locale_shaped() {
    let paths = route_paths();
    assert!(paths.len() > 20, "the routes were found: {paths:?}");
    let shaped: Vec<&String> = paths
        .iter()
        .filter(|p| !p.starts_with("/{locale}"))
        .filter(|p| {
            let first = p.trim_start_matches('/').split('/').next().unwrap_or("");
            common::locale::is_locale_shaped(first)
        })
        .collect();
    assert!(shaped.is_empty(), "{shaped:?}");
}

/// Every guest page is served only under `/{locale}`, except the FR-4
/// endpoints that act and redirect, and the machine-read files.
#[test]
fn every_page_is_under_the_locale_prefix() {
    const UNPREFIXED: [&str; 10] = [
        "/logout",
        "/currency/{code}",
        "/language/{code}",
        "/language/offer/dismiss",
        "/auth/google",
        "/auth/google/link",
        "/auth/google/callback",
        "/robots.txt",
        "/sitemap.xml",
        "/listings/{slug}/calendar.ics",
    ];
    let stray: Vec<String> = route_paths()
        .into_iter()
        .filter(|p| !p.starts_with("/{locale}") && !UNPREFIXED.contains(&p.as_str()))
        .collect();
    assert!(stray.is_empty(), "pages outside /{{locale}}: {stray:?}");
}

/// The guest shell wraps only localized pages.
#[test]
fn the_layout_is_under_the_locale_prefix() {
    let source = production_source(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/layout.rs"));
    assert!(source.contains(r#"#[layout("/{locale}")]"#), "{source}");
}

// ---- Spec 108 FR-10: the stored language preference (Task 11) ----

/// The account pages behind the same layers as production.
async fn serve_account() -> Result<(String, MockServer), Box<dyn std::error::Error>> {
    use crate::pages::{auth, profile, register};
    serve_with(|router| {
        router
            .page(auth::login_page)
            .page(auth::login_submit)
            .page(register::register_page)
            .page(register::register_submit)
            .page(profile::profile_page)
            .page(profile::profile_submit)
    })
    .await
}

/// `pages` behind the production guest layers (locale, entry redirect,
/// cookies, sessions), with every backend pointed at one mock server.
pub(crate) async fn serve_with(
    pages: impl FnOnce(topcoat::router::RouterBuilder) -> topcoat::router::RouterBuilder,
) -> Result<(String, MockServer), Box<dyn std::error::Error>> {
    let api = MockServer::start().await;
    let client = TopcoatApiClient::new(
        AuthenticatedClient::with_token_provider(Arc::new(FixedIdToken)),
        api.uri(),
        api.uri(),
        api.uri(),
    );
    let router = pages(Router::builder())
        .layer(locale_layer)
        .layer(web_ui_common::l10n::PinLocale::new(En))
        .layer(EntryRedirect)
        .layer(CookieLayer::new())
        .with(SessionTokenStore::new(
            CookieTokenStore::new().name("op_guest_session"),
        ))
        .with(client)
        .with(ServiceJwt::from_secret("test-jwt-secret-for-guest-tests")?)
        .build();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = topcoat::serve(listener, router).await;
    });
    Ok((format!("http://{addr}"), api))
}

/// A same-origin form post.
pub(crate) fn post_form(
    client: &reqwest::Client,
    url: String,
    form: &[(&str, &str)],
) -> reqwest::RequestBuilder {
    client
        .post(url)
        .header("sec-fetch-site", "same-origin")
        .form(form)
}

/// The `op_locale` value the response sets, if any.
fn locale_set_cookie(res: &reqwest::Response) -> Option<String> {
    res.headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| v.strip_prefix("op_locale="))
        .and_then(|v| v.split(';').next())
        .map(str::to_string)
}

/// Mocks a successful sign-in as `account` and the session it stores.
async fn accept_login(api: &MockServer, account: &common::models::UserResponse) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};
    let now = chrono::Utc::now();
    Mock::given(method("POST"))
        .and(path("/api/v1/users/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(account))
        .mount(api)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/sessions"))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(common::models::SessionResponse {
                token_hash: "tok".to_string(),
                user_id: account.id,
                email: account.email.clone(),
                name: "Guest User".to_string(),
                role: "guest".to_string(),
                namespace: "guest".to_string(),
                created_at: now,
                last_accessed_at: now,
                expires_at: now.timestamp() + 3600,
            }),
        )
        .mount(api)
        .await;
}

#[tokio::test]
async fn registering_under_es_saves_spanish() -> Result<(), Box<dyn std::error::Error>> {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (base, api) = serve_account().await?;
    Mock::given(method("POST"))
        .and(path("/api/v1/users"))
        .and(body_partial_json(
            serde_json::json!({ "preferred_locale": "es" }),
        ))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(user(uuid::Uuid::new_v4(), Some("es"))),
        )
        .expect(1)
        .mount(&api)
        .await;
    let res = post_form(
        &no_redirects()?,
        format!("{base}/es/register"),
        &[
            ("first_name", "Ana"),
            ("last_name", "López"),
            ("email", "guest@example.com"),
            ("password", "long-enough"),
        ],
    )
    .send()
    .await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&res).as_deref(),
        Some("/es/verify?email=guest%40example.com")
    );
    Ok(())
}

#[tokio::test]
async fn the_register_page_speaks_french_and_posts_to_its_prefix()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, _api) = serve_account().await?;
    let body = no_redirects()?
        .get(format!("{base}/fr/register"))
        .send()
        .await?
        .text()
        .await?;
    for expected in [
        r#"action="/fr/register""#,
        "Créer un compte",
        r#"href="/fr/login""#,
    ] {
        assert!(body.contains(expected), "{expected}: {body}");
    }
    Ok(())
}

#[tokio::test]
async fn signing_in_without_a_saved_language_saves_the_one_in_use()
-> Result<(), Box<dyn std::error::Error>> {
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, ResponseTemplate};
    let (base, api) = serve_account().await?;
    let account = user(uuid::Uuid::new_v4(), None);
    accept_login(&api, &account).await;
    Mock::given(method("PATCH"))
        .and(path(format!("/api/v1/users/user/{}", account.id)))
        .and(body_partial_json(
            serde_json::json!({ "preferred_locale": "fr" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(user(account.id, Some("fr"))))
        .expect(1)
        .mount(&api)
        .await;
    let res = post_form(
        &no_redirects()?,
        format!("{base}/fr/login"),
        &[
            ("email", "guest@example.com"),
            ("password", "pw"),
            ("redirect", "/fr/bookings"),
        ],
    )
    .send()
    .await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res).as_deref(), Some("/fr/bookings"));
    assert_eq!(locale_set_cookie(&res).as_deref(), Some("fr"));
    Ok(())
}

#[tokio::test]
async fn signing_in_keeps_a_saved_language_and_remembers_it()
-> Result<(), Box<dyn std::error::Error>> {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};
    let (base, api) = serve_account().await?;
    let account = user(uuid::Uuid::new_v4(), Some("es"));
    accept_login(&api, &account).await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&api)
        .await;
    let res = post_form(
        &no_redirects()?,
        format!("{base}/fr/login"),
        &[("email", "guest@example.com"), ("password", "pw")],
    )
    .send()
    .await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(locale_set_cookie(&res).as_deref(), Some("es"));
    Ok(())
}

#[tokio::test]
async fn a_failed_backfill_does_not_block_sign_in() -> Result<(), Box<dyn std::error::Error>> {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};
    let (base, api) = serve_account().await?;
    let account = user(uuid::Uuid::new_v4(), None);
    accept_login(&api, &account).await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&api)
        .await;
    let res = post_form(
        &no_redirects()?,
        format!("{base}/es/login"),
        &[("email", "guest@example.com"), ("password", "pw")],
    )
    .send()
    .await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(locale_set_cookie(&res).as_deref(), Some("es"));
    Ok(())
}

#[tokio::test]
async fn changing_the_language_saves_it_for_the_session_guest_and_moves_the_page()
-> Result<(), Box<dyn std::error::Error>> {
    use wiremock::matchers::{body_partial_json, method, path, path_regex};
    use wiremock::{Mock, ResponseTemplate};
    let (base, api) = serve_account().await?;
    let user_id = sign_in(&api, Some("en")).await;
    // Only the signed-in guest's own record may be written.
    Mock::given(method("PATCH"))
        .and(path(format!("/api/v1/users/user/{user_id}")))
        .and(body_partial_json(
            serde_json::json!({ "preferred_locale": "fr" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(user(user_id, Some("fr"))))
        .expect(1)
        .mount(&api)
        .await;
    Mock::given(method("PATCH"))
        .and(path_regex(r"^/api/v1/users/user/"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .with_priority(10)
        .mount(&api)
        .await;
    let res = post_form(
        &no_redirects()?,
        format!("{base}/en/profile"),
        &[
            ("first_name", "Guest"),
            ("last_name", "User"),
            ("slug", "guest-user"),
            ("default_currency", "USD"),
            ("preferred_locale", "fr"),
            // A smuggled ID is not a profile field and must be ignored.
            ("user_id", "00000000-0000-0000-0000-000000000001"),
        ],
    )
    .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
    .send()
    .await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res).as_deref(), Some("/fr/profile?saved=1"));
    assert_eq!(locale_set_cookie(&res).as_deref(), Some("fr"));
    Ok(())
}

#[tokio::test]
async fn the_profile_page_offers_each_language_with_the_saved_one_selected()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, api) = serve_account().await?;
    sign_in(&api, Some("es")).await;
    let body = no_redirects()?
        .get(format!("{base}/en/profile"))
        .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
        .send()
        .await?
        .text()
        .await?;
    for expected in [
        r#"<option value="en" lang="en">English</option>"#,
        r#"<option value="es" lang="es" selected="">Español</option>"#,
        r#"<option value="fr" lang="fr">Français</option>"#,
        r#"action="/en/profile""#,
    ] {
        assert!(body.contains(expected), "{expected}: {body}");
    }
    Ok(())
}

#[tokio::test]
async fn signed_out_guests_are_sent_to_sign_in_in_their_language()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, _api) = serve_account().await?;
    let res = no_redirects()?
        .get(format!("{base}/es/profile"))
        .send()
        .await?;
    let target = location(&res).unwrap_or_default();
    assert!(
        target.starts_with("/es/login?redirect=%2Fes%2Fprofile"),
        "{}: {target}",
        res.status()
    );
    Ok(())
}

/// A `// l10n-later` link points at a page that has not moved under
/// `/{locale}` yet. Once it has, the marker must go and the link be
/// prefixed: this fails until it is.
#[test]
fn deferred_links_point_at_pages_not_yet_localized() {
    let localized: Vec<String> = route_paths()
        .into_iter()
        .filter_map(|p| p.strip_prefix("/{locale}/").map(str::to_string))
        .collect();
    let mut stale = Vec::new();
    let mut found = 0;
    for (name, path) in scanned_files() {
        for line in production_source(&path).lines() {
            if !line.contains("// l10n-later") {
                continue;
            }
            found += 1;
            let Some(at) = line.find("\"/") else {
                stale.push(format!("{name}: no URL on: {}", line.trim()));
                continue;
            };
            let target: String = line[at + 2..]
                .chars()
                .take_while(|c| !matches!(c, '"' | '?'))
                .collect();
            if localized.iter().any(|route| route_matches(route, &target)) {
                stale.push(format!("{name}: {}", line.trim()));
            }
        }
    }
    assert!(found > 0 || stale.is_empty());
    assert!(
        stale.is_empty(),
        "these pages are localized now; prefix the links and drop `// l10n-later`:\n{}",
        stale.join("\n")
    );
}

/// Whether `route` (`listings/{slug}/enquire`) matches `target`
/// (`listings/{slug}/enquire`, `requests/{id}`), segment by segment.
fn route_matches(route: &str, target: &str) -> bool {
    let route: Vec<&str> = route.split('/').collect();
    let target: Vec<&str> = target.split('/').collect();
    route.len() == target.len()
        && route
            .iter()
            .zip(&target)
            .all(|(a, b)| a == b || a.starts_with('{') || b.starts_with('{'))
}

#[test]
fn deferred_link_targets_match_routes_by_segment() {
    assert!(route_matches("requests/{id}", "requests/{id}"));
    assert!(route_matches(
        "listings/{slug}/enquire",
        "listings/{slug}/enquire"
    ));
    assert!(!route_matches("listings/{slug}", "listings/{slug}/enquire"));
    assert!(!route_matches("bookings/{id}", "bookings"));
}
