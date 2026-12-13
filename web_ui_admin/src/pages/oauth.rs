//! Admin-portal Google OAuth 2.0 / OIDC initiation, callback, and interstitial link routes.

use common::locale::SupportedLocale;
use common::oauth::{
    OAuthExchangeRequest, OAuthExchangeResponse, OAuthFlowIntent, OAuthLinkConfirmRequest,
    OAuthProfileLinkRequest, OAuthUiError, PortalTarget,
};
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
    OAUTH_STATE_TTL_SECS, OAuthCookieSigner, constant_time_eq, generate_pkce_pair,
    generate_random_token, safe_oauth_redirect,
};
use web_client::session::require_admin;
use web_ui_common::components::domain::google_sign_in_button::oauth_error_from_call;

use crate::pages::register::urlencode;
use crate::support::{
    cookie_secure, portal_role, post_login_target, service_token, start_admin_session,
};

const OAUTH_STATE_COOKIE_PATH: &str = "/auth/google";
const OAUTH_LINK_COOKIE_PATH: &str = "/auth/link-google";

#[derive(Deserialize, Default)]
struct InitQuery {
    redirect: Option<String>,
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

/// Password confirmation form submitted from `/auth/link-google`.
#[derive(Deserialize)]
pub struct AdminLinkInterstitialForm {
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
    let cookie = Cookie::build((OAUTH_STATE_COOKIE_NAME, String::new()))
        .path(OAUTH_STATE_COOKIE_PATH)
        .max_age(Duration::ZERO)
        .same_site(SameSite::Lax)
        .http_only(true)
        .secure(cookie_secure(cx));
    cookies(cx).add(cookie);
}

fn set_oauth_link_cookie(cx: &Cx, value: String) {
    let cookie = Cookie::build((OAUTH_LINK_COOKIE_NAME, value))
        .path(OAUTH_LINK_COOKIE_PATH)
        .max_age(Duration::seconds(OAUTH_LINK_TTL_SECS))
        .same_site(SameSite::Lax)
        .http_only(true)
        .secure(cookie_secure(cx));
    cookies(cx).add(cookie);
}

fn clear_oauth_link_cookie(cx: &Cx) {
    let cookie = Cookie::build((OAUTH_LINK_COOKIE_NAME, String::new()))
        .path(OAUTH_LINK_COOKIE_PATH)
        .max_age(Duration::ZERO)
        .same_site(SameSite::Lax)
        .http_only(true)
        .secure(cookie_secure(cx));
    cookies(cx).add(cookie);
}

fn login_error_url(err: OAuthUiError) -> String {
    format!("/login?oauth_error={}", err.as_str())
}

fn account_error_url(err: OAuthUiError) -> String {
    format!("/account?oauth_error={}", err.as_str())
}

/// Initiates Google OAuth 2.0 / OIDC login for pre-existing admin-portal accounts (`GET /auth/google`).
/// Returns direct `404` when `GOOGLE_CLIENT_ID` is unset or disabled in HSTS/cloud mode without `ADMIN_BASE_URL`.
#[route(GET "/auth/google")]
pub async fn oauth_google_init(cx: &Cx) -> Result<Response> {
    let Some(cfg) = try_context::<GoogleOAuthPortalConfig>(cx).cloned() else {
        return Ok(direct_404());
    };
    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;

    let query = parse_query_params::<InitQuery>(cx).unwrap_or_default();
    let next = safe_oauth_redirect(query.redirect.as_deref(), "/admin");

    let (verifier, challenge) = generate_pkce_pair();
    let state = generate_random_token();
    let nonce = generate_random_token();
    let state_jwt = signer
        .mint_state_token(
            PortalTarget::Admin,
            state.clone(),
            nonce.clone(),
            verifier,
            next,
            SupportedLocale::En,
            OAuthFlowIntent::Login,
        )
        .map_err(|e| web_client::app_error(format!("OAuth state signing failed: {e}")))?;

    let authorize_url = cfg
        .build_authorize_url(&state, &nonce, &challenge)
        .map_err(|e| web_client::app_error(format!("Invalid Google auth URL: {e}")))?;

    set_oauth_state_cookie(cx, state_jwt);
    Ok(direct_redirect(StatusCode::FOUND, &authorize_url))
}

/// Initiates Google OAuth 2.0 linking for an already signed-in console actor (`POST /auth/google/link`).
#[route(POST "/auth/google/link")]
pub async fn oauth_google_link_init(cx: &Cx) -> Result<Response> {
    let Some(cfg) = try_context::<GoogleOAuthPortalConfig>(cx).cloned() else {
        return Ok(direct_404());
    };
    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;

    let Ok(actor) = require_admin(cx).await else {
        return Ok(direct_redirect(StatusCode::SEE_OTHER, "/login"));
    };

    let (verifier, challenge) = generate_pkce_pair();
    let state = generate_random_token();
    let nonce = generate_random_token();
    let state_jwt = signer
        .mint_state_token(
            PortalTarget::Admin,
            state.clone(),
            nonce.clone(),
            verifier,
            "/account?oauth_linked=1".to_string(),
            SupportedLocale::En,
            OAuthFlowIntent::Link {
                initiating_user_id: actor.user_id,
            },
        )
        .map_err(|e| web_client::app_error(format!("OAuth state signing failed: {e}")))?;

    let authorize_url = cfg
        .build_authorize_url(&state, &nonce, &challenge)
        .map_err(|e| web_client::app_error(format!("Invalid Google auth URL: {e}")))?;

    set_oauth_state_cookie(cx, state_jwt);
    Ok(direct_redirect(StatusCode::SEE_OTHER, &authorize_url))
}

/// Handles Google's OAuth 2.0 callback (`GET /auth/google/callback`), always clearing
/// `op_oauth_state` unconditionally and enforcing `portal_role` before establishing an admin session.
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
    clear_oauth_state_cookie(cx);

    let Ok(query) = parse_query_params::<CallbackQuery>(cx) else {
        tracing::warn!("malformed admin Google OAuth callback query parameters");
        return Ok(direct_redirect(
            StatusCode::SEE_OTHER,
            &login_error_url(OAuthUiError::SessionExpired),
        ));
    };

    let Some(raw_cookie) = raw_state_cookie else {
        tracing::warn!("admin Google OAuth callback missing op_oauth_state cookie");
        return Ok(direct_redirect(
            StatusCode::SEE_OTHER,
            &login_error_url(OAuthUiError::SessionExpired),
        ));
    };

    let Ok(state_claims) = signer.verify_state(&raw_cookie, PortalTarget::Admin) else {
        tracing::warn!("admin Google OAuth callback invalid or expired op_oauth_state cookie");
        return Ok(direct_redirect(
            StatusCode::SEE_OTHER,
            &login_error_url(OAuthUiError::SessionExpired),
        ));
    };

    let is_link_flow = matches!(state_claims.flow, OAuthFlowIntent::Link { .. });

    if query.error.is_some() {
        let target = if is_link_flow {
            account_error_url(OAuthUiError::Cancelled)
        } else {
            login_error_url(OAuthUiError::Cancelled)
        };
        return Ok(direct_redirect(StatusCode::SEE_OTHER, &target));
    }

    let Some(query_state) = query.state.as_deref() else {
        let target = if is_link_flow {
            account_error_url(OAuthUiError::SessionExpired)
        } else {
            login_error_url(OAuthUiError::SessionExpired)
        };
        return Ok(direct_redirect(StatusCode::SEE_OTHER, &target));
    };

    if !constant_time_eq(query_state, &state_claims.state) {
        tracing::warn!("admin Google OAuth callback CSRF state mismatch");
        let target = if is_link_flow {
            account_error_url(OAuthUiError::SessionExpired)
        } else {
            login_error_url(OAuthUiError::SessionExpired)
        };
        return Ok(direct_redirect(StatusCode::SEE_OTHER, &target));
    }

    let Some(code) = query
        .code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    else {
        let target = if is_link_flow {
            account_error_url(OAuthUiError::VerificationFailed)
        } else {
            login_error_url(OAuthUiError::VerificationFailed)
        };
        return Ok(direct_redirect(StatusCode::SEE_OTHER, &target));
    };

    let api = get_api_client(cx);
    let safe_next = safe_oauth_redirect(Some(&state_claims.next), "/admin");

    match state_claims.flow {
        OAuthFlowIntent::Link { initiating_user_id } => {
            let Ok(actor) = require_admin(cx).await else {
                return Ok(direct_redirect(
                    StatusCode::SEE_OTHER,
                    &login_error_url(OAuthUiError::SessionExpired),
                ));
            };
            if actor.user_id != initiating_user_id {
                tracing::warn!(
                    "admin OAuth link callback active user differs from initiating_user_id"
                );
                return Ok(direct_redirect(
                    StatusCode::SEE_OTHER,
                    &account_error_url(OAuthUiError::SessionExpired),
                ));
            }
            let user_jwt = service_token(cx, &actor)?;
            let req_body = OAuthProfileLinkRequest {
                code: code.to_string(),
                code_verifier: state_claims.code_verifier,
                nonce: state_claims.nonce,
                portal: PortalTarget::Admin,
            };
            match api.link_my_google_identity_as(&req_body, &user_jwt).await {
                Ok(_) => Ok(direct_redirect(
                    StatusCode::SEE_OTHER,
                    "/account?oauth_linked=1",
                )),
                Err(err) => Ok(direct_redirect(
                    StatusCode::SEE_OTHER,
                    &account_error_url(oauth_error_from_call(&err)),
                )),
            }
        }
        OAuthFlowIntent::Login => {
            let req_body = OAuthExchangeRequest {
                code: code.to_string(),
                code_verifier: state_claims.code_verifier,
                nonce: state_claims.nonce,
                portal: PortalTarget::Admin,
                preferred_locale: None,
            };
            match api.oauth_google_exchange(&req_body).await {
                Ok(OAuthExchangeResponse::Authenticated { user }) => {
                    let Some(role) = portal_role(&user) else {
                        tracing::warn!(user_id = %user.id, "rejected admin OAuth login for non-console role");
                        return Ok(direct_redirect(
                            StatusCode::SEE_OTHER,
                            &login_error_url(OAuthUiError::AccountNotEligible),
                        ));
                    };
                    match start_admin_session(cx, &user, role).await {
                        Ok(()) => Ok(direct_redirect(
                            StatusCode::SEE_OTHER,
                            post_login_target(role, &safe_next),
                        )),
                        Err(err) => {
                            tracing::error!(error = %err, "failed to establish admin OAuth session");
                            Ok(direct_redirect(
                                StatusCode::SEE_OTHER,
                                &login_error_url(OAuthUiError::ProviderUnavailable),
                            ))
                        }
                    }
                }
                Ok(OAuthExchangeResponse::LinkConfirmationRequired { link_token, .. }) => {
                    set_oauth_link_cookie(cx, link_token);
                    let target = format!("/auth/link-google?next={}", urlencode(&safe_next));
                    Ok(direct_redirect(StatusCode::SEE_OTHER, &target))
                }
                Err(err) => Ok(direct_redirect(
                    StatusCode::SEE_OTHER,
                    &login_error_url(oauth_error_from_call(&err)),
                )),
            }
        }
    }
}

#[component]
async fn admin_link_google_card(cx: &Cx, email: String, next: String) -> Result<impl View> {
    let label = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground";
    Ok(view! {
        <div
            class="w-full max-w-md space-y-6 rounded-xl border border-border bg-card p-8 text-card-foreground"
        >
            <div class="space-y-1">
                <h1 class="text-2xl font-semibold">"Confirm password to link Google"</h1>
                <p class="text-sm text-muted-foreground">
                    "An Our Places console account already exists for "
                    <span class="font-medium text-foreground">(email)</span>
                    ". Enter your current password to link Google sign-in."
                </p>
            </div>
            <form
                id="admin-link-google-form"
                method="post"
                action="/auth/link-google"
                class="space-y-4"
            >
                <input type="hidden" name="next" value=(next) />
                <label class=(label) for="admin-link-google-password">"Password"</label>
                <input
                    id="admin-link-google-password"
                    name="password"
                    type="password"
                    autocomplete="current-password"
                    class=(input)
                />
                <div class="flex flex-col gap-3 pt-2">
                    <button
                        id="btn-admin-link-google-confirm"
                        type="submit"
                        name="action"
                        value="confirm"
                        class="h-11 w-full rounded-lg bg-primary text-sm font-medium text-primary-foreground"
                    >
                        "Confirm and link Google"
                    </button>
                    <button
                        id="btn-admin-link-google-cancel"
                        type="submit"
                        name="action"
                        value="cancel"
                        class="btn btn-outline w-full"
                    >
                        "Cancel"
                    </button>
                </div>
            </form>
        </div>
    })
}

/// Renders the admin-portal interstitial password confirmation prompt (`GET /auth/link-google`).
#[page("/auth/link-google")]
pub async fn link_google_page(cx: &Cx) -> Result<impl View> {
    if try_context::<GoogleOAuthPortalConfig>(cx).is_none() {
        return Err(not_found().into());
    }
    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;

    let raw = cookies(cx)
        .get(OAUTH_LINK_COOKIE_NAME)
        .map(|c| c.value().to_string());
    let claims = raw
        .as_deref()
        .and_then(|tok| signer.verify_link(tok, PortalTarget::Admin).ok());

    let Some(claims) = claims else {
        clear_oauth_link_cookie(cx);
        return Err(see_other(login_error_url(OAuthUiError::LinkConfirmationFailed)).into());
    };

    let q = parse_query_params::<LinkInterstitialQuery>(cx).unwrap_or_default();
    let safe_next = safe_oauth_redirect(q.next.as_deref(), "/admin");

    Ok(view! {
        admin_link_google_card(email: claims.provider_email, next: safe_next)
    })
}

/// Completes or cancels admin interstitial password confirmation (`POST /auth/link-google`),
/// clearing `op_oauth_link` unconditionally on both outcomes.
#[page(POST "/auth/link-google")]
pub async fn link_google_submit(
    cx: &Cx,
    /// Submitted password confirmation payload.
    Form(form): Form<AdminLinkInterstitialForm>,
) -> Result<()> {
    if try_context::<GoogleOAuthPortalConfig>(cx).is_none() {
        return Err(not_found().into());
    }

    let raw_link_token = cookies(cx)
        .get(OAUTH_LINK_COOKIE_NAME)
        .map(|c| c.value().to_string());
    clear_oauth_link_cookie(cx);

    if form.action == "cancel" {
        return Err(see_other(login_error_url(OAuthUiError::Cancelled)).into());
    }

    let Some(link_token) = raw_link_token.filter(|s| !s.trim().is_empty()) else {
        return Err(see_other(login_error_url(OAuthUiError::LinkConfirmationFailed)).into());
    };

    if form.password.is_empty() {
        return Err(see_other(login_error_url(OAuthUiError::LinkConfirmationFailed)).into());
    }

    let signer = try_context::<OAuthCookieSigner>(cx)
        .cloned()
        .ok_or_else(|| web_client::app_error("OAuth cookie signer is missing"))?;
    if signer
        .verify_link(&link_token, PortalTarget::Admin)
        .is_err()
    {
        return Err(see_other(login_error_url(OAuthUiError::LinkConfirmationFailed)).into());
    }

    let safe_next = safe_oauth_redirect(Some(&form.next), "/admin");
    let req_body = OAuthLinkConfirmRequest {
        link_token,
        password: form.password,
        portal: PortalTarget::Admin,
    };

    match get_api_client(cx)
        .oauth_google_link_confirm(&req_body)
        .await
    {
        Ok(user) => {
            let Some(role) = portal_role(&user) else {
                return Err(see_other(login_error_url(OAuthUiError::AccountNotEligible)).into());
            };
            match start_admin_session(cx, &user, role).await {
                Ok(()) => Err(see_other(post_login_target(role, &safe_next)).into()),
                Err(err) => {
                    tracing::error!(error = %err, "failed to store admin session after link confirm");
                    Err(see_other(login_error_url(OAuthUiError::ProviderUnavailable)).into())
                }
            }
        }
        Err(err) => Err(see_other(login_error_url(oauth_error_from_call(&err))).into()),
    }
}
