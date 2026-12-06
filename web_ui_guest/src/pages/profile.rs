use common::models::{UpdateUserRequest, UserResponse};
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page, parse_query_params},
    view::{View, component, view},
};
use web_client::get_api_client;
use web_ui_common::components::domain::currency_selector::currency_option_list;

use crate::l10n::{active, path, t};
use crate::support::{guest, remember_currency, remember_locale};
use common::locale::SupportedLocale;
use web_ui_common::l10n::{endonym, plain};

/// Editable profile fields.
#[derive(Deserialize)]
pub struct ProfileForm {
    /// First name.
    pub first_name: String,
    /// Last name.
    pub last_name: String,
    /// Phone number.
    #[serde(default)]
    pub phone_number: String,
    /// Preferred display currency.
    #[serde(default)]
    pub default_currency: String,
    /// Public handle used in `/listings?host={slug}`.
    #[serde(default)]
    pub slug: String,
    /// Preferred portal language (spec 108 FR-10); blank keeps the current one.
    #[serde(default)]
    pub preferred_locale: String,
}

/// The language `<option>`s, each in its own language, `current` selected.
fn language_options(current: SupportedLocale) -> Vec<(&'static str, &'static str, bool)> {
    SupportedLocale::ALL
        .iter()
        .map(|&locale| (locale.code(), endonym(locale), locale == current))
        .collect()
}

/// The guest's saved language, else the one they are browsing in.
fn profile_locale(cx: &Cx, user: &UserResponse) -> SupportedLocale {
    user.preferred_locale
        .as_deref()
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| active(cx))
}

#[derive(Deserialize, Default)]
struct ProfileQuery {
    saved: Option<String>,
}

#[component]
async fn profile_view(
    cx: &Cx,
    user: UserResponse,
    saved: bool,
    error: Option<String>,
) -> Result<impl View> {
    let label = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground normal-case tracking-normal font-normal";
    let currency = user.default_currency.clone();
    let languages = language_options(profile_locale(cx, &user));
    Ok(view! {
        <div class="mx-auto max-w-2xl space-y-6">
            <div class="space-y-1">
                <h1 class="font-serif text-[clamp(28px,4vw,40px)]">(t!(profile_heading))</h1>
                <p class="text-sm text-muted-foreground">(user.email.clone())</p>
            </div>
            if saved {
                <p role="status" class="rounded-lg border border-border p-3 text-sm">
                    (t!(profile_saved))
                </p>
            }
            if let Some(error) = error {
                <p
                    role="alert"
                    class="rounded-lg border border-destructive p-3 text-sm text-destructive"
                >
                    (error)
                </p>
            }
            <form
                method="post"
                action=(path(cx, "/profile"))
                class="space-y-4 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6"
            >
                <div class="grid gap-4 sm:grid-cols-2">
                    <div>
                        <label class=(label) for="profile-first-name">
                            (t!(account_first_name))
                        </label>
                        <input
                            id="profile-first-name"
                            name="first_name"
                            required=(true)
                            autocomplete="given-name"
                            value=(user.first_name.clone())
                            class=(input)
                        />
                    </div>
                    <div>
                        <label class=(label) for="profile-last-name">(t!(account_last_name))</label>
                        <input
                            id="profile-last-name"
                            name="last_name"
                            required=(true)
                            autocomplete="family-name"
                            value=(user.last_name.clone())
                            class=(input)
                        />
                    </div>
                </div>
                <div>
                    <label class=(label) for="profile-phone">(t!(profile_phone))</label>
                    <input
                        id="profile-phone"
                        name="phone_number"
                        type="tel"
                        autocomplete="tel"
                        value=(user.phone_number.clone().unwrap_or_default())
                        class=(input)
                    />
                </div>
                <div>
                    <label class=(label) for="profile-slug">(t!(profile_slug))</label>
                    <div
                        class="mt-1 flex items-center overflow-hidden rounded-lg border border-border bg-card text-sm focus-within:ring-2 focus-within:ring-primary"
                    >
                        <span class="shrink-0 pl-3 text-muted-foreground">
                            (path(cx, "/listings?host="))
                        </span>
                        <input
                            id="profile-slug"
                            name="slug"
                            required=(true)
                            maxlength=(common::slug::MAX_SLUG_CHARS.to_string())
                            autocapitalize="none"
                            spellcheck="false"
                            aria-describedby="profile-slug-hint"
                            value=(user.slug.clone())
                            class="h-11 min-w-0 flex-1 bg-transparent pr-3 text-foreground outline-none"
                        />
                    </div>
                    <p
                        id="profile-slug-hint"
                        class="mt-1 text-xs text-muted-foreground"
                    >
                        (t!(profile_slug_hint))
                    </p>
                </div>
                <div>
                    <label class=(label) for="profile-currency">
                        (t!(profile_currency))
                    </label>
                    <select id="profile-currency" name="default_currency" class=(input)>
                        currency_option_list(current: currency.clone())
                    </select>
                </div>
                <div>
                    <label class=(label) for="profile-language">(t!(profile_language))</label>
                    <select id="profile-language" name="preferred_locale" class=(input)>
                        for (code, name, selected) in languages {
                            <option value=(code) lang=(code) selected=(selected)>(name)</option>
                        }
                    </select>
                </div>
                <button
                    type="submit"
                    class="h-11 rounded-full bg-primary px-6 text-sm font-medium text-primary-foreground"
                >
                    (t!(profile_submit))
                </button>
            </form>
        </div>
    })
}

/// The signed-in guest's profile.
#[page("/{locale}/profile")]
pub async fn profile_page(cx: &Cx) -> Result<impl View> {
    let guest = guest(cx).await?;
    let user = get_api_client(cx)
        .get_user_profile(guest.user_id)
        .await
        .map_err(web_client::app_error)?;
    let saved = parse_query_params::<ProfileQuery>(cx)
        .ok()
        .and_then(|q| q.saved)
        .is_some();
    Ok(view! { profile_view(user: user, saved: saved, error: None) })
}

/// Saves the guest's own profile. The user ID always comes from the session.
#[page(POST "/{locale}/profile")]
pub async fn profile_submit(
    cx: &Cx,
    /// The profile form.
    Form(form): Form<ProfileForm>,
) -> Result<impl View> {
    let guest = guest(cx).await?;
    let api = get_api_client(cx);
    let first = form.first_name.trim().to_string();
    let last = form.last_name.trim().to_string();
    let slug = common::slug::user_slug(&form.slug);
    let locale = form
        .preferred_locale
        .parse::<SupportedLocale>()
        .inspect_err(|_| {
            if !form.preferred_locale.is_empty() {
                tracing::warn!(code = %form.preferred_locale, "ignored unsupported profile language");
            }
        })
        .ok();
    let error = if first.is_empty() || last.is_empty() {
        Some(plain(cx, t!(profile_error_names)))
    } else if let Err(message) = &slug {
        Some(message.clone())
    } else {
        let slug = slug.ok();
        let request = UpdateUserRequest {
            first_name: Some(first),
            last_name: Some(last),
            phone_number: Some(form.phone_number.trim().to_string()).filter(|p| !p.is_empty()),
            // Shape only; the API checks the currency is active.
            default_currency: common::currency::CurrencyCode::try_from(
                form.default_currency.as_str(),
            )
            .map(String::from)
            .map_err(|e| tracing::warn!(error = %e, "ignored malformed profile currency"))
            .ok(),
            // Blank or unsupported leaves the saved language as it is.
            preferred_locale: locale.map(|l| l.code().to_string()),
            email: None,
            password: None,
            is_active: None,
            is_verified: None,
            attributes: None,
            roles: None,
            booker_profile: None,
            host_profile: None,
            slug: slug.clone(),
        };
        let currency = request.default_currency.clone();
        match api.update_user(guest.user_id, &request).await {
            Ok(_) => {
                // The saved currency is also what they browse in from now on.
                if let Some(code) = currency {
                    remember_currency(cx, &code);
                }
                // So does the saved language, and the page reloads in it.
                let target = match locale {
                    Some(locale) => {
                        remember_locale(cx, locale);
                        format!("/{locale}/profile?saved=1")
                    }
                    None => path(cx, "/profile?saved=1"),
                };
                return Err(see_other(target).into());
            }
            Err(e) if e.to_string().contains("already taken") => Some(plain(
                cx,
                t!(profile_error_slug_taken, slug: slug.unwrap_or_default()),
            )),
            Err(e) => {
                tracing::info!("profile update rejected: {e}");
                Some(plain(cx, t!(profile_error_save)))
            }
        }
    };
    let user = api
        .get_user_profile(guest.user_id)
        .await
        .map_err(web_client::app_error)?;
    Ok(view! { profile_view(user: user, saved: false, error: error) })
}
