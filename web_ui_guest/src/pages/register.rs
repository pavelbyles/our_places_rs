use common::models::{NewBookerProfile, NewUserRequest};
use common::oauth::OAuthUiError;
use common::query::urlencode;
use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, try_context},
    router::{content::Form, error::see_other, page, parse_query_params},
    view::{View, component, view},
};

use crate::l10n::{active, path, t};
use crate::seo::titles;
use web_client::get_api_client;
use web_client::oauth::{GoogleOAuthPortalConfig, safe_oauth_redirect};
use web_ui_common::components::domain::google_sign_in_button::{
    google_sign_in_button, oauth_error_text,
};
use web_ui_common::l10n::plain;

#[derive(Deserialize, Default)]
struct RegisterQuery {
    redirect: Option<String>,
    oauth_error: Option<String>,
}

/// Registration form fields.
#[derive(Deserialize, Default, Clone)]
pub struct RegisterForm {
    /// First name.
    pub first_name: String,
    /// Last name.
    pub last_name: String,
    /// Email address.
    pub email: String,
    /// Password (at least 8 characters).
    #[serde(default)]
    pub password: String,
}

const MIN_PASSWORD_LEN: usize = 8;

#[component]
async fn register_form(
    cx: &Cx,
    form: RegisterForm,
    error: Option<String>,
    redirect: String,
    oauth_error: Option<OAuthUiError>,
) -> Result<impl View> {
    let label = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground";
    let locale = active(cx).code();
    let oauth_enabled = try_context::<GoogleOAuthPortalConfig>(cx).is_some();
    let oauth_redirect = safe_oauth_redirect(
        (!redirect.is_empty()).then_some(redirect.as_str()),
        &path(cx, "/"),
    );
    let oauth_href = format!(
        "/auth/google?locale={}&redirect={}", // l10n-allow: oauth route
        urlencode(locale),
        urlencode(&oauth_redirect),
    );
    let oauth_alert = oauth_error.map(|err| oauth_error_text(cx, err));
    Ok(view! {
        <div
            class="mx-auto w-full max-w-md space-y-6 rounded-[var(--radius-surface,16px)] border border-border bg-card p-8 text-card-foreground"
        >
            <div class="space-y-1 text-center">
                <h1 class="sr-only">(t!(register_heading))</h1>
                <h2 class="font-serif text-3xl">(t!(register_title))</h2>
                <p class="text-sm text-muted-foreground">
                    (t!(register_lede))
                </p>
            </div>
            if let Some(msg) = oauth_alert {
                <div
                    id="oauth-register-error"
                    role="alert"
                    class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                >
                    (msg)
                </div>
            }
            if let Some(error) = error {
                <div
                    id="reg-error"
                    role="alert"
                    class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                >
                    (error)
                </div>
            }
            <form method="post" action=(path(cx, "/register")) class="space-y-4">
                <div class="grid grid-cols-2 gap-3">
                    <div>
                        <label class=(label) for="reg-first-name">(t!(account_first_name))</label>
                        <input
                            id="reg-first-name"
                            name="first_name"
                            required=(true)
                            autocomplete="given-name"
                            value=(form.first_name)
                            class=(input)
                        />
                    </div>
                    <div>
                        <label class=(label) for="reg-last-name">(t!(account_last_name))</label>
                        <input
                            id="reg-last-name"
                            name="last_name"
                            required=(true)
                            autocomplete="family-name"
                            value=(form.last_name)
                            class=(input)
                        />
                    </div>
                </div>
                <label class=(label) for="reg-email">(t!(account_email))</label>
                <input
                    id="reg-email"
                    name="email"
                    type="email"
                    required=(true)
                    autocomplete="email"
                    value=(form.email)
                    class=(input)
                />
                <label class=(label) for="reg-password">(t!(account_password))</label>
                <input
                    id="reg-password"
                    name="password"
                    type="password"
                    required=(true)
                    minlength="8"
                    autocomplete="new-password"
                    aria-describedby="reg-password-hint"
                    class=(input)
                />
                <p id="reg-password-hint" class="text-xs text-muted-foreground">
                    (t!(register_password_hint))
                </p>
                <button
                    id="btn-guest-reg"
                    type="submit"
                    class="h-11 w-full rounded-[var(--radius-control,10px)] bg-primary text-[15px] font-medium text-primary-foreground"
                >
                    (t!(register_submit))
                </button>
            </form>
            google_sign_in_button(href: oauth_href, enabled: oauth_enabled)
            <p class="text-center text-sm text-muted-foreground">
                (t!(register_have_account)) " "
                <a href=(path(cx, "/login"))>(t!(login_submit))</a>
            </p>
        </div>
    })
}

/// The guest registration page.
#[page("/{locale}/register", with(titles::metadata(titles::REGISTER)))]
pub async fn register_page(cx: &Cx) -> Result<impl View> {
    let q = parse_query_params::<RegisterQuery>(cx).unwrap_or_default();
    let redirect = q.redirect.unwrap_or_default();
    let oauth_error = q.oauth_error.as_deref().and_then(OAuthUiError::from_query);
    Ok(view! {
        register_form(
            form: RegisterForm::default(),
            error: None,
            redirect: redirect,
            oauth_error: oauth_error
        )
    })
}

/// Creates a booker account through `user_api` (server-side; the legacy page
/// called `localhost:8083` from the browser) and goes to verification.
#[page(POST "/{locale}/register")]
pub async fn register_submit(
    cx: &Cx,
    /// The submitted registration form.
    Form(form): Form<RegisterForm>,
) -> Result<impl View> {
    let error = if form.password.chars().count() < MIN_PASSWORD_LEN {
        Some(plain(cx, t!(register_error_password)))
    } else {
        let request = NewUserRequest {
            email: form.email.trim().to_string(),
            password: form.password.clone(),
            first_name: form.first_name.trim().to_string(),
            last_name: form.last_name.trim().to_string(),
            phone_number: None,
            is_active: true,
            is_verified: false,
            attributes: None,
            roles: Some(vec!["booker".to_string()]),
            booker_profile: Some(NewBookerProfile {
                emergency_contacts: None,
                booking_preferences: None,
                loyalty: None,
            }),
            host_profile: None,
            default_currency: None,
            // The language they registered in (spec 108 FR-10).
            preferred_locale: Some(active(cx).code().to_string()),
        };
        match get_api_client(cx).create_user(&request).await {
            Ok(user) => {
                let target = path(cx, &format!("/verify?email={}", urlencode(&user.email)));
                return Err(see_other(target).into());
            }
            Err(e) => {
                tracing::info!("guest registration rejected: {e}");
                let text = e.to_string().to_lowercase();
                let message =
                    if text.contains("exist") || text.contains("duplicate") || text.contains("409")
                    {
                        t!(register_error_exists)
                    } else if text.contains("valid") || text.contains("400") {
                        t!(register_error_invalid)
                    } else {
                        t!(register_error_unavailable)
                    };
                Some(plain(cx, message))
            }
        }
    };
    let form = RegisterForm {
        password: String::new(),
        ..form
    };
    Ok(view! {
        register_form(
            form: form,
            error: error,
            redirect: String::new(),
            oauth_error: None
        )
    })
}
