//! Localized password setup and reset confirmation routes (`/{locale}/reset-password`).

use common::turnover::PasswordTokenRedeemRequest;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page, parse_query_params},
    view::{View, component, view},
};
use web_client::{client::UserCallError, get_api_client};
use web_ui_common::l10n::plain;

use crate::l10n::{path, t};
use crate::seo::titles;

const MIN_PASSWORD_LEN: usize = 8;

#[derive(Deserialize, Default)]
struct ResetPasswordQuery {
    token: Option<String>,
}

/// Submitted password setup or reset form payload.
#[derive(Deserialize, Clone)]
pub struct GuestResetPasswordForm {
    /// Opaque single-use password setup/reset token from query string.
    #[serde(default)]
    pub token: String,
    /// Chosen password.
    #[serde(default)]
    pub new_password: String,
    /// Confirmation password.
    #[serde(default)]
    pub confirm_password: String,
}

#[derive(Clone, PartialEq, Eq)]
enum ResetViewState {
    Form {
        token: String,
        error: Option<String>,
    },
    InvalidOrExpired,
}

#[component]
async fn guest_reset_password_card(cx: &Cx, state: ResetViewState) -> Result<impl View> {
    let field = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground";
    Ok(view! {
        <div
            class="mx-auto w-full max-w-md space-y-6 rounded-[var(--radius-surface,16px)] border border-border bg-card p-8 text-card-foreground"
        >
            <div class="space-y-1 text-center">
                <h1 class="sr-only">(t!(reset_password_heading))</h1>
                <h2 class="font-serif text-3xl">(t!(reset_password_title))</h2>
                <p class="text-sm text-muted-foreground">(t!(reset_password_lede))</p>
            </div>
            match state {
                ResetViewState::Form { token, error } => {
                    <form
                        id="guest-reset-password-form"
                        method="post"
                        action=(path(cx, "/reset-password"))
                        class="space-y-4"
                    >
                        <input type="hidden" name="token" value=(token) />
                        if let Some(msg) = error {
                            <div
                                id="guest-reset-password-error"
                                role="alert"
                                class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                            >
                                (msg)
                            </div>
                        }
                        <div>
                            <label class=(field) for="reset-new-password">(t!(reset_password_new))</label>
                            <input
                                id="reset-new-password"
                                name="new_password"
                                type="password"
                                required=(true)
                                minlength=(MIN_PASSWORD_LEN.to_string())
                                autocomplete="new-password"
                                class=(input)
                            />
                        </div>
                        <div>
                            <label class=(field) for="reset-confirm-password">(t!(reset_password_confirm))</label>
                            <input
                                id="reset-confirm-password"
                                name="confirm_password"
                                type="password"
                                required=(true)
                                minlength=(MIN_PASSWORD_LEN.to_string())
                                autocomplete="new-password"
                                class=(input)
                            />
                        </div>
                        <button
                            id="btn-guest-reset-password"
                            type="submit"
                            class="h-11 w-full rounded-[var(--radius-control,10px)] bg-primary text-[15px] font-medium text-primary-foreground"
                        >
                            (t!(reset_password_submit))
                        </button>
                    </form>
                }
                ResetViewState::InvalidOrExpired => {
                    <div id="guest-reset-password-expired" class="space-y-4 text-center">
                        <div
                            role="alert"
                            class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                        >
                            (t!(reset_password_error_invalid_token))
                        </div>
                        <a
                            id="guest-reset-back-login"
                            href=(path(cx, "/login"))
                            class="btn btn-outline w-full"
                        >
                            (t!(reset_password_back_login))
                        </a>
                    </div>
                }
            }
        </div>
    })
}

/// Renders the guest password setup/reset confirmation page (`GET /{locale}/reset-password`).
/// Email links hitting unprefixed `/reset-password?token=...` redirect here via `EntryRedirect`.
#[page("/{locale}/reset-password", with(titles::metadata(titles::SIGN_IN)))]
pub async fn guest_reset_password_page(cx: &Cx) -> Result<impl View> {
    let token = parse_query_params::<ResetPasswordQuery>(cx)
        .ok()
        .and_then(|q| q.token)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let state = match token {
        Some(token) => ResetViewState::Form { token, error: None },
        None => ResetViewState::InvalidOrExpired,
    };
    Ok(view! { guest_reset_password_card(state: state) })
}

/// Redeems the single-use password setup/reset token (`POST /{locale}/reset-password`).
#[page(POST "/{locale}/reset-password")]
pub async fn guest_reset_password_submit(
    cx: &Cx,
    /// Submitted password setup/reset form.
    Form(form): Form<GuestResetPasswordForm>,
) -> Result<impl View> {
    let token = form.token.trim().to_string();
    let state = if token.is_empty() {
        ResetViewState::InvalidOrExpired
    } else if form.new_password.chars().count() < MIN_PASSWORD_LEN {
        ResetViewState::Form {
            token,
            error: Some(plain(cx, t!(register_error_password))),
        }
    } else if form.new_password != form.confirm_password {
        ResetViewState::Form {
            token,
            error: Some(plain(cx, t!(reset_password_error_mismatch))),
        }
    } else {
        let req = PasswordTokenRedeemRequest {
            token: token.clone(),
            new_password: form.new_password,
        };
        match get_api_client(cx).confirm_password_reset(&req).await {
            Ok(()) => return Err(see_other(path(cx, "/login?reset=1")).into()),
            Err(UserCallError::Unauthorized) => ResetViewState::InvalidOrExpired,
            Err(UserCallError::Api(rej)) if rej.status == 400 || rej.status == 401 => {
                ResetViewState::InvalidOrExpired
            }
            Err(UserCallError::Api(rej)) => ResetViewState::Form {
                token,
                error: Some(rej.message),
            },
            Err(err) => {
                tracing::error!(error = %err, "guest password reset confirmation failed");
                ResetViewState::Form {
                    token,
                    error: Some(plain(cx, t!(reset_password_error_unavailable))),
                }
            }
        }
    };
    Ok(view! { guest_reset_password_card(state: state) })
}
