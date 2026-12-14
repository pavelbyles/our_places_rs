//! Guest-portal Google OAuth 2.0 / OIDC initiation, callback, and interstitial link routes.

use common::locale::SupportedLocale;
use common::oauth::{
    OAuthExchangeRequest, OAuthExchangeResponse, OAuthFlowIntent, OAuthLinkConfirmRequest,
    OAuthProfileLinkRequest, OAuthUiError, PortalTarget,
};
use common::query::urlencode;
use serde::Deserialize;
use topcoat::Result;
use topcoat::context::{Cx, try_context};
use topcoat::cookie::{Cookie, Cookies, SameSite, cookies, time::Duration};
use topcoat::router::{
    Body, StatusCode,
    content::Form,
    error::{not_found, see_other},
    page, parse_query_params,
    response::Response,
    route,
};
use topcoat::view::{View, component, view};
use web_client::get_api_client;
use web_client::oauth::{
    GoogleOAuthPortalConfig, OAUTH_LINK_COOKIE_NAME, OAUTH_LINK_TTL_SECS, OAUTH_STATE_COOKIE_NAME,
    OAUTH_STATE_TTL_SECS, OAuthCookieSigner, OAuthStateClaims, constant_time_eq,
    generate_pkce_pair, generate_random_token, safe_oauth_redirect,
};
use web_client::session::require_guest;
use web_ui_common::components::domain::google_sign_in_button::oauth_error_from_call;

use crate::l10n::{LOCALE_COOKIE, active, path, t};
use crate::seo::titles;
use crate::support::{cookie_secure, service_token, start_guest_session_with_locale};

const OAUTH_STATE_COOKIE_PATH: &str = "/auth/google"; // l10n-allow: oauth route

#[derive(Deserialize, Default)]
struct InitQuery {
    redirect: Option<String>,
    locale: Option<String>,
}

#[derive(Deserialize, Default)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize, Default)]
struct LinkInterstitialQuery {
    next: Option<String>,
}

/// Password confirmation form submitted from `/{locale}/auth/link-google`.
#[derive(Deserialize)]
pub struct LinkInterstitialForm {
    /// Action button value (`"confirm"` or `"cancel"`).
    #[serde(default)]
    pub action: String,
    /// Existing Our Places password entered by the user.
    #[serde(default)]
    pub password: String,
    /// Relative destination after confirmation completes.
    #[serde(default)]
    pub next: String,
}

fn direct_404() -> Response {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Body::from("Not Found"))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn direct_redirect(status: StatusCode, location: &str) -> Response {
    Response::builder()
        .status(status)
        .header("location", location)
        .header("cache-control", "private, no-store")
        .body(Body::empty())
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn set_oauth_state_cookie(cx: &Cx, value: String) {
    let cookie = Cookie::build((OAUTH_STATE_COOKIE_NAME, value))
        .path(OAUTH_STATE_COOKIE_PATH)
        .max_age(Duration::seconds(OAUTH_STATE_TTL_SECS))
        .same_site(SameSite::Lax)
        .http_only(true)
        .secure(cookie_secure(cx));
    cookies(cx).add(cookie);
}

fn clear_oauth_state_cookie(cx: &Cx) {
    let cookie = Cookie::build((OAUTH_STATE_COOKIE_NAME, String::default()))
        .path(OAUTH_STATE_COOKIE_PATH)
        .max_age(Duration::ZERO)
        .same_site(SameSite::Lax)
        .http_only(true)
        .secure(cookie_secure(cx));
    cookies(cx).add(cookie);
}

fn oauth_link_cookie_path(locale: SupportedLocale) -> String {
    format!("/{}/auth/link-google", locale.code()) // l10n-allow: dynamic locale prefix
}

fn set_oauth_link_cookie(cx: &Cx, locale: SupportedLocale, value: String) {
    let cookie = Cookie::build((OAUTH_LINK_COOKIE_NAME, value))
        .path(oauth_link_cookie_path(locale))
        .max_age(Duration::seconds(OAUTH_LINK_TTL_SECS))
        .same_site(SameSite::Lax)
        .http_only(true)
        .secure(cookie_secure(cx));
    cookies(cx).add(cookie);
}

fn clear_oauth_link_cookie(cx: &Cx, locale: SupportedLocale) {
    let cookie = Cookie::build((OAUTH_LINK_COOKIE_NAME, String::default()))
        .path(oauth_link_cookie_path(locale))
        .max_age(Duration::ZERO)
        .same_site(SameSite::Lax)
        .http_only(true)
        .secure(cookie_secure(cx));
    cookies(cx).add(cookie);
}

fn locale_from_cookie(cx: &Cx) -> SupportedLocale {
    cookies(cx)
        .get(LOCALE_COOKIE)
        .and_then(|c| c.value().parse::<SupportedLocale>().ok())
        .unwrap_or(SupportedLocale::En)
}

fn login_error_url(locale: SupportedLocale, err: OAuthUiError) -> String {
    format!(
        "/{}/login?oauth_error={}", // l10n-allow: dynamic locale prefix
        locale.code(),
        err.as_str()
    )
}

fn profile_error_url(locale: SupportedLocale, err: OAuthUiError) -> String {
    format!(
        "/{}/profile?oauth_error={}", // l10n-allow: dynamic locale prefix
        locale.code(),
        err.as_str()
    )
}

fn profile_linked_url(locale: SupportedLocale) -> String {
    format!("/{}/profile?oauth_linked=1", locale.code()) // l10n-allow: dynamic locale prefix
}

/// Initiates Google OAuth 2.0 / OIDC login or registration for the guest portal (`GET /auth/google`).
/// Returns direct `404` when `GOOGLE_CLIENT_ID` is unset so `EntryRedirect` never redirects to `/en/...`.
#[route(GET "/auth/google")]
pub async fn oauth_google_init(cx: &Cx) -> Result<Response> {
    let Some(cfg) = try_context::<GoogleOAuthPortalConfig>(cx).cloned() else {
        return Ok(direct_404());
    };
    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;

    let query = parse_query_params::<InitQuery>(cx).unwrap_or_default();
    let locale = query
        .locale
        .as_deref()
        .and_then(|s| s.trim().parse::<SupportedLocale>().ok())
        .unwrap_or_else(|| locale_from_cookie(cx));
    let fallback_path = format!("/{}", locale.code()); // l10n-allow: dynamic locale prefix
    let next = safe_oauth_redirect(query.redirect.as_deref(), &fallback_path);

    let (verifier, challenge) = generate_pkce_pair();
    let state = generate_random_token();
    let nonce = generate_random_token();
    let state_jwt = signer
        .mint_state_token(
            PortalTarget::Guest,
            state.clone(),
            nonce.clone(),
            verifier,
            next,
            locale,
            OAuthFlowIntent::Login,
        )
        .map_err(|e| web_client::app_error(format!("OAuth state signing failed: {e}")))?;

    let authorize_url = cfg
        .build_authorize_url(&state, &nonce, &challenge)
        .map_err(|e| web_client::app_error(format!("Invalid Google auth URL: {e}")))?;

    set_oauth_state_cookie(cx, state_jwt);
    Ok(direct_redirect(StatusCode::FOUND, &authorize_url))
}

/// Initiates Google OAuth 2.0 linking for an already signed-in guest (`POST /auth/google/link`).
#[route(POST "/auth/google/link")]
pub async fn oauth_google_link_init(cx: &Cx) -> Result<Response> {
    let Some(cfg) = try_context::<GoogleOAuthPortalConfig>(cx).cloned() else {
        return Ok(direct_404());
    };
    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;

    let locale = locale_from_cookie(cx);
    let Ok(guest) = require_guest(cx).await else {
        let target = format!("/{}/login", locale.code()); // l10n-allow: dynamic locale prefix
        return Ok(direct_redirect(StatusCode::SEE_OTHER, &target));
    };

    let (verifier, challenge) = generate_pkce_pair();
    let state = generate_random_token();
    let nonce = generate_random_token();
    let state_jwt = signer
        .mint_state_token(
            PortalTarget::Guest,
            state.clone(),
            nonce.clone(),
            verifier,
            profile_linked_url(locale),
            locale,
            OAuthFlowIntent::Link {
                initiating_user_id: guest.user_id,
            },
        )
        .map_err(|e| web_client::app_error(format!("OAuth state signing failed: {e}")))?;

    let authorize_url = cfg
        .build_authorize_url(&state, &nonce, &challenge)
        .map_err(|e| web_client::app_error(format!("Invalid Google auth URL: {e}")))?;

    set_oauth_state_cookie(cx, state_jwt);
    Ok(direct_redirect(StatusCode::SEE_OTHER, &authorize_url))
}

fn callback_error_redirect(
    locale: SupportedLocale,
    is_link_flow: bool,
    err: OAuthUiError,
) -> Response {
    let target = if is_link_flow {
        profile_error_url(locale, err)
    } else {
        login_error_url(locale, err)
    };
    direct_redirect(StatusCode::SEE_OTHER, &target)
}

fn validate_callback_code(
    query: &CallbackQuery,
    state_claims: &OAuthStateClaims,
) -> std::result::Result<String, Response> {
    let flow_locale = state_claims.locale;
    let is_link_flow = matches!(state_claims.flow, OAuthFlowIntent::Link { .. });

    if query.error.is_some() {
        return Err(callback_error_redirect(
            flow_locale,
            is_link_flow,
            OAuthUiError::Cancelled,
        ));
    }

    let Some(query_state) = query.state.as_deref() else {
        return Err(callback_error_redirect(
            flow_locale,
            is_link_flow,
            OAuthUiError::SessionExpired,
        ));
    };

    if !constant_time_eq(query_state, &state_claims.state) {
        tracing::warn!("Google OAuth callback CSRF state mismatch");
        return Err(callback_error_redirect(
            flow_locale,
            is_link_flow,
            OAuthUiError::SessionExpired,
        ));
    }

    query
        .code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            callback_error_redirect(flow_locale, is_link_flow, OAuthUiError::VerificationFailed)
        })
}

async fn complete_guest_link_callback(
    cx: &Cx,
    initiating_user_id: uuid::Uuid,
    code: String,
    state_claims: OAuthStateClaims,
) -> Result<Response> {
    let flow_locale = state_claims.locale;
    let Ok(guest) = require_guest(cx).await else {
        return Ok(direct_redirect(
            StatusCode::SEE_OTHER,
            &login_error_url(flow_locale, OAuthUiError::SessionExpired),
        ));
    };
    if guest.user_id != initiating_user_id {
        tracing::warn!("OAuth link callback active user differs from initiating_user_id");
        return Ok(direct_redirect(
            StatusCode::SEE_OTHER,
            &profile_error_url(flow_locale, OAuthUiError::SessionExpired),
        ));
    }
    let user_jwt = service_token(cx, &guest)?;
    let req_body = OAuthProfileLinkRequest {
        code,
        code_verifier: state_claims.code_verifier,
        nonce: state_claims.nonce,
        portal: PortalTarget::Guest,
    };
    match get_api_client(cx)
        .link_my_google_identity_as(&req_body, &user_jwt)
        .await
    {
        Ok(_) => Ok(direct_redirect(
            StatusCode::SEE_OTHER,
            &profile_linked_url(flow_locale),
        )),
        Err(err) => Ok(direct_redirect(
            StatusCode::SEE_OTHER,
            &profile_error_url(flow_locale, oauth_error_from_call(&err)),
        )),
    }
}

async fn complete_guest_login_callback(
    cx: &Cx,
    code: String,
    state_claims: OAuthStateClaims,
    safe_next: &str,
) -> Result<Response> {
    let flow_locale = state_claims.locale;
    let req_body = OAuthExchangeRequest {
        code,
        code_verifier: state_claims.code_verifier,
        nonce: state_claims.nonce,
        portal: PortalTarget::Guest,
        preferred_locale: Some(flow_locale.code().to_string()),
    };
    match get_api_client(cx).oauth_google_exchange(&req_body).await {
        Ok(OAuthExchangeResponse::Authenticated { user }) => {
            match start_guest_session_with_locale(cx, &user, flow_locale).await {
                Ok(()) => Ok(direct_redirect(StatusCode::SEE_OTHER, safe_next)),
                Err(err) => {
                    tracing::error!(error = %err, "failed to establish guest OAuth session");
                    Ok(direct_redirect(
                        StatusCode::SEE_OTHER,
                        &login_error_url(flow_locale, OAuthUiError::ProviderUnavailable),
                    ))
                }
            }
        }
        Ok(OAuthExchangeResponse::LinkConfirmationRequired { link_token, .. }) => {
            set_oauth_link_cookie(cx, flow_locale, link_token);
            let target = format!(
                "/{}/auth/link-google?next={}", // l10n-allow: dynamic locale prefix
                flow_locale.code(),
                urlencode(safe_next)
            );
            Ok(direct_redirect(StatusCode::SEE_OTHER, &target))
        }
        Err(err) => Ok(direct_redirect(
            StatusCode::SEE_OTHER,
            &login_error_url(flow_locale, oauth_error_from_call(&err)),
        )),
    }
}

/// Handles Google's OAuth 2.0 callback (`GET /auth/google/callback`), always clearing
/// `op_oauth_state` regardless of query parsing, cancellation, or error outcomes.
#[route(GET "/auth/google/callback")]
pub async fn oauth_google_callback(cx: &Cx) -> Result<Response> {
    let Some(_) = try_context::<GoogleOAuthPortalConfig>(cx) else {
        return Ok(direct_404());
    };
    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;

    let raw_state_cookie = cookies(cx)
        .get(OAUTH_STATE_COOKIE_NAME)
        .map(|c| c.value().to_string());
    // Unconditionally clear transient state cookie on every callback hit.
    clear_oauth_state_cookie(cx);

    let fallback_locale = locale_from_cookie(cx);
    let Ok(query) = parse_query_params::<CallbackQuery>(cx) else {
        tracing::warn!("malformed Google OAuth callback query parameters");
        return Ok(callback_error_redirect(
            fallback_locale,
            false,
            OAuthUiError::SessionExpired,
        ));
    };

    let Some(raw_cookie) = raw_state_cookie else {
        tracing::warn!("Google OAuth callback missing op_oauth_state cookie");
        return Ok(callback_error_redirect(
            fallback_locale,
            false,
            OAuthUiError::SessionExpired,
        ));
    };

    let Ok(state_claims) = signer.verify_state(&raw_cookie, PortalTarget::Guest) else {
        tracing::warn!("Google OAuth callback invalid or expired op_oauth_state cookie");
        return Ok(callback_error_redirect(
            fallback_locale,
            false,
            OAuthUiError::SessionExpired,
        ));
    };

    let code = match validate_callback_code(&query, &state_claims) {
        Ok(code) => code,
        Err(response) => return Ok(response),
    };

    let locale_fallback = format!("/{}", state_claims.locale.code()); // l10n-allow: dynamic locale prefix
    let safe_next = safe_oauth_redirect(Some(&state_claims.next), &locale_fallback);
    match state_claims.flow {
        OAuthFlowIntent::Link { initiating_user_id } => {
            complete_guest_link_callback(cx, initiating_user_id, code, state_claims).await
        }
        OAuthFlowIntent::Login => {
            complete_guest_login_callback(cx, code, state_claims, &safe_next).await
        }
    }
}

#[component]
async fn link_google_card(cx: &Cx, email: String, next: String) -> Result<impl View> {
    let field = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground";
    Ok(view! {
        <div
            class="mx-auto w-full max-w-md space-y-6 rounded-[var(--radius-surface,16px)] border border-border bg-card p-8 text-card-foreground"
        >
            <div class="space-y-1 text-center">
                <h1 class="sr-only">(t!(link_google_heading))</h1>
                <h2 class="font-serif text-3xl">(t!(link_google_title))</h2>
                <p class="text-sm text-muted-foreground">
                    (t!(link_google_lede, email: email))
                </p>
            </div>
            <form
                id="guest-link-google-form"
                method="post"
                action=(path(cx, "/auth/link-google"))
                class="space-y-4"
            >
                <input type="hidden" name="next" value=(next) />
                <label class=(field) for="link-google-password">(t!(account_password))</label>
                <input
                    id="link-google-password"
                    name="password"
                    type="password"
                    autocomplete="current-password"
                    class=(input)
                />
                <div class="flex flex-col gap-3 pt-2">
                    <button
                        id="btn-link-google-confirm"
                        type="submit"
                        name="action"
                        value="confirm"
                        class="h-11 w-full rounded-[var(--radius-control,10px)] bg-primary text-[15px] font-medium text-primary-foreground"
                    >
                        (t!(link_google_confirm))
                    </button>
                    <button
                        id="btn-link-google-cancel"
                        type="submit"
                        name="action"
                        value="cancel"
                        class="btn btn-outline w-full"
                    >
                        (t!(link_google_cancel))
                    </button>
                </div>
            </form>
        </div>
    })
}

/// Renders the interstitial password confirmation prompt before linking Google to an existing
/// verified password account (`GET /{locale}/auth/link-google`).
#[page("/{locale}/auth/link-google", with(titles::metadata(titles::SIGN_IN)))]
pub async fn link_google_page(cx: &Cx) -> Result<impl View> {
    if try_context::<GoogleOAuthPortalConfig>(cx).is_none() {
        return Err(not_found().into());
    }
    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;

    let locale = active(cx);
    let raw = cookies(cx)
        .get(OAUTH_LINK_COOKIE_NAME)
        .map(|c| c.value().to_string());
    let claims = raw
        .as_deref()
        .and_then(|tok| signer.verify_link(tok, PortalTarget::Guest).ok());

    let Some(claims) = claims else {
        clear_oauth_link_cookie(cx, locale);
        return Err(see_other(login_error_url(
            locale,
            OAuthUiError::LinkConfirmationFailed,
        ))
        .into());
    };

    let q = parse_query_params::<LinkInterstitialQuery>(cx).unwrap_or_default();
    let safe_next = safe_oauth_redirect(q.next.as_deref(), &path(cx, "/"));

    Ok(view! {
        link_google_card(email: claims.provider_email, next: safe_next)
    })
}

/// Completes or cancels interstitial password confirmation (`POST /{locale}/auth/link-google`),
/// clearing `op_oauth_link` unconditionally on both paths.
#[page(POST "/{locale}/auth/link-google")]
pub async fn link_google_submit(
    cx: &Cx,
    /// Password confirmation form.
    Form(form): Form<LinkInterstitialForm>,
) -> Result<()> {
    if try_context::<GoogleOAuthPortalConfig>(cx).is_none() {
        return Err(not_found().into());
    }
    let locale = active(cx);
    let raw_link_token = cookies(cx)
        .get(OAUTH_LINK_COOKIE_NAME)
        .map(|c| c.value().to_string());
    clear_oauth_link_cookie(cx, locale);

    if form.action == "cancel" {
        return Err(see_other(login_error_url(locale, OAuthUiError::Cancelled)).into());
    }

    let Some(link_token) = raw_link_token.filter(|s| !s.trim().is_empty()) else {
        return Err(see_other(login_error_url(
            locale,
            OAuthUiError::LinkConfirmationFailed,
        ))
        .into());
    };

    if form.password.is_empty() {
        return Err(see_other(login_error_url(
            locale,
            OAuthUiError::LinkConfirmationFailed,
        ))
        .into());
    }

    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;
    if signer
        .verify_link(&link_token, PortalTarget::Guest)
        .is_err()
    {
        return Err(see_other(login_error_url(
            locale,
            OAuthUiError::LinkConfirmationFailed,
        ))
        .into());
    }

    let safe_next = safe_oauth_redirect(Some(&form.next), &path(cx, "/"));
    let req_body = OAuthLinkConfirmRequest {
        link_token,
        password: form.password,
        portal: PortalTarget::Guest,
    };

    match get_api_client(cx)
        .oauth_google_link_confirm(&req_body)
        .await
    {
        Ok(user) => match start_guest_session_with_locale(cx, &user, locale).await {
            Ok(()) => Err(see_other(safe_next).into()),
            Err(err) => {
                tracing::error!(error = %err, "failed to establish session after Google link confirm");
                Err(see_other(login_error_url(locale, OAuthUiError::ProviderUnavailable)).into())
            }
        },
        Err(err) => Err(see_other(login_error_url(locale, oauth_error_from_call(&err))).into()),
    }
}
