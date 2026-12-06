use common::models::LoginRequest;
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page, parse_query_params},
    view::{View, component, view},
};

use crate::seo::titles;
use web_client::{auth::token_hash_to_hex, get_api_client, redirect::safe_redirect};

use crate::l10n::{path, t};
use crate::support::start_guest_session;
use common::query::urlencode;
use web_ui_common::l10n::plain;

#[derive(Deserialize, Default)]
struct LoginQuery {
    redirect: Option<String>,
    verified: Option<String>,
}

/// Login form fields.
#[derive(Deserialize)]
pub struct LoginForm {
    /// Email address.
    pub email: String,
    /// Password.
    pub password: String,
    /// Where to go after signing in (same-origin paths only).
    #[serde(default)]
    pub redirect: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginError {
    Invalid,
    Unavailable,
}

impl LoginError {
    fn message(&self, cx: &Cx) -> String {
        let text = match self {
            Self::Invalid => t!(login_error_invalid),
            Self::Unavailable => t!(login_error_unavailable),
        };
        plain(cx, text)
    }
}

#[component]
async fn login_form(
    cx: &Cx,
    email: String,
    redirect: String,
    error: Option<LoginError>,
    verified: bool,
) -> Result<impl View> {
    let field = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground";
    Ok(view! {
        <div
            class="mx-auto w-full max-w-md space-y-6 rounded-[var(--radius-surface,16px)] border border-border bg-card p-8 text-card-foreground"
        >
            <div class="space-y-1 text-center">
                <h1 class="sr-only">(t!(login_heading))</h1>
                <h2 class="font-serif text-3xl">(t!(login_welcome))</h2>
                <p class="text-sm text-muted-foreground">
                    (t!(login_lede))
                </p>
            </div>
            if verified {
                <p role="status" class="rounded-lg border border-border p-3 text-sm">
                    (t!(login_verified))
                </p>
            }
            if let Some(err) = error {
                <div
                    id="guest-login-error"
                    role="alert"
                    class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                >
                    <span id="guest-login-error-text">(err.message(cx))</span>
                </div>
            }
            <form
                id="guest-login-form"
                method="post"
                action=(path(cx, "/login"))
                class="space-y-4"
            >
                <input type="hidden" name="redirect" value=(redirect) />
                <label class=(field) for="guest-email">(t!(account_email))</label>
                <input
                    id="guest-email"
                    name="email"
                    type="email"
                    required=(true)
                    autocomplete="email"
                    value=(email)
                    class=(input)
                />
                <label class=(field) for="guest-password">(t!(account_password))</label>
                <input
                    id="guest-password"
                    name="password"
                    type="password"
                    required=(true)
                    autocomplete="current-password"
                    class=(input)
                />
                <button
                    id="btn-guest-login"
                    type="submit"
                    class="h-11 w-full rounded-[var(--radius-control,10px)] bg-primary text-[15px] font-medium text-primary-foreground"
                >
                    (t!(login_submit))
                </button>
            </form>
            <p class="text-center text-sm text-muted-foreground">
                (t!(login_have_code)) " "
                <a href=(path(cx, "/verify"))>(t!(login_verify_link))</a>
            </p>
            <p class="text-center text-sm text-muted-foreground">
                (t!(login_new_here)) " "
                <a href=(path(cx, "/register"))>(t!(login_register_link))</a>
            </p>
        </div>
    })
}

/// The guest sign-in page.
#[page("/{locale}/login", with(titles::metadata(titles::SIGN_IN)))]
pub async fn login_page(cx: &Cx) -> Result<impl View> {
    let q = parse_query_params::<LoginQuery>(cx).unwrap_or_default();
    let redirect = q.redirect.unwrap_or_default();
    let verified = q.verified.is_some();
    Ok(view! {
        login_form(
            email: String::new(),
            redirect: redirect,
            error: None,
            verified: verified
        )
    })
}

/// Signs a guest in: verifies the credentials with `user_api`, replaces any
/// existing session (fixation defence) and stores the new one in the
/// `guest` namespace, then redirects to a same-origin `redirect`. An
/// unverified account (the password was right) goes to the code prompt.
#[page(POST "/{locale}/login")]
pub async fn login_submit(
    cx: &Cx,
    /// The submitted login form.
    Form(form): Form<LoginForm>,
) -> Result<impl View> {
    let api = get_api_client(cx);
    let login = LoginRequest {
        email: form.email.clone(),
        password: form.password,
    };
    let error = match api.login_user(&login).await {
        Err(e) => {
            if e.to_string().to_lowercase().contains("not verified") {
                let query = format!("?email={}&unverified=1", urlencode(&form.email));
                let target = path(cx, "/verify") + &query;
                return Err(see_other(target).into());
            }
            tracing::info!("guest sign-in rejected");
            Some(LoginError::Invalid)
        }
        Ok(user) => match start_guest_session(cx, &user).await {
            Ok(()) => return Err(see_other(safe_redirect(&form.redirect)).into()),
            Err(e) => {
                tracing::error!("{e}");
                Some(LoginError::Unavailable)
            }
        },
    };
    let (email, redirect) = (form.email, form.redirect);
    Ok(view! {
        login_form(email: email, redirect: redirect, error: error, verified: false)
    })
}

async fn end_session(cx: &Cx) -> Result<()> {
    if let Some(hash) = topcoat::session::stop(cx).await.ok().flatten()
        && let Err(e) = get_api_client(cx)
            .delete_session(&token_hash_to_hex(&hash))
            .await
    {
        tracing::warn!("failed to delete guest session: {e}");
    }
    // Unprefixed on purpose: the entry redirect picks the language from the
    // remembered cookie, as the session that knew it has just ended.
    Err(see_other("/login").into()) // l10n-allow
}

/// Signs out (kept as GET for parity with the legacy portal's link).
#[page("/logout")]
pub async fn logout_page(cx: &Cx) -> Result<impl View> {
    end_session(cx).await?;
    Ok(view! {})
}

/// Signs out from the header's form.
#[page(POST "/logout")]
pub async fn logout_submit(cx: &Cx) -> Result<impl View> {
    end_session(cx).await?;
    Ok(view! {})
}
