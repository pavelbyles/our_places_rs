use common::models::{NewReviewRequest, ReviewTokenInfoResponse};
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{not_found, see_other},
        page, parse_query_params,
    },
    view::{View, component, view},
};
use web_ui_common::components::star_rating::star_rating_input;
use web_ui_common::l10n::{fmt, plain};

use crate::l10n::{active, path, t};
use topcoat::l10n::DateTimeStyle;

/// The categories guests rate, by form field prefix.
const CATEGORIES: [&str; 4] = ["cleanliness", "accuracy", "location", "value"];

/// The visible name of a rating category.
fn category_label(cx: &Cx, field: &str) -> String {
    let text = match field {
        "cleanliness" => t!(review_cat_cleanliness),
        "accuracy" => t!(review_cat_accuracy),
        "location" => t!(review_cat_location),
        "value" => t!(review_cat_value),
        other => return other.to_string(),
    };
    plain(cx, text)
}

#[derive(Deserialize, Default)]
struct TokenQuery {
    token: Option<String>,
}

/// Review form fields.
#[derive(Deserialize)]
pub struct ReviewForm {
    /// The review token from the post-stay email.
    pub token: String,
    /// Cleanliness, 1–5.
    pub cleanliness_rating: i32,
    /// Accuracy, 1–5.
    pub accuracy_rating: i32,
    /// Location, 1–5.
    pub location_rating: i32,
    /// Value, 1–5.
    pub value_rating: i32,
    /// Public review.
    #[serde(default)]
    pub public_review_text: String,
    /// Private note to the host.
    #[serde(default)]
    pub private_host_feedback: String,
}

/// Review tokens are URL-safe; anything else is rejected before it is put
/// into a backend URL.
fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 128
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Looks the token up with `listing_api`. Unknown, expired and already-used
/// tokens all become a 404.
async fn token_info(token: &str) -> Result<ReviewTokenInfoResponse> {
    if !valid_token(token) {
        return Err(not_found().into());
    }
    common::app_client::get_review_token_info(token)
        .await
        .ok()
        .filter(|info| info.is_valid)
        .ok_or_else(|| not_found().into())
}

#[component]
async fn review_form(
    cx: &Cx,
    info: ReviewTokenInfoResponse,
    token: String,
    error: Option<String>,
) -> Result<impl View> {
    let label = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block w-full rounded-lg border border-border bg-card px-3 py-2 text-sm text-foreground normal-case tracking-normal font-normal";
    let locale = active(cx);
    let stay = plain(
        cx,
        t!(
            review_stay,
            listing: info.listing_name.as_str(),
            check_in: fmt::date(locale, info.check_in, DateTimeStyle::Medium),
            check_out: fmt::date(locale, info.check_out, DateTimeStyle::Medium)
        ),
    );
    let categories: Vec<(String, String)> = CATEGORIES
        .iter()
        .map(|field| (format!("{field}_rating"), category_label(cx, field)))
        .collect();
    Ok(view! {
        <div class="mx-auto max-w-2xl space-y-6">
            <div class="space-y-1">
                <h1 class="font-serif text-[clamp(28px,4vw,40px)]">(t!(review_heading))</h1>
                <p class="text-sm text-muted-foreground">
                    (stay)
                </p>
            </div>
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
                action=(path(cx, "/reviews/submit"))
                class="space-y-6 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6"
            >
                <input type="hidden" name="token" value=(token) />
                <div class="grid gap-6 sm:grid-cols-2">
                    for (name, title) in categories {
                        star_rating_input(name: name, label: title)
                    }
                </div>
                <label class=(label) for="public-review">
                    (t!(review_public))
                    <textarea
                        id="public-review"
                        name="public_review_text"
                        rows="4"
                        maxlength="2000"
                        class=(input)
                    ></textarea>
                </label>
                <label class=(label) for="private-feedback">
                    (t!(review_private))
                    <textarea
                        id="private-feedback"
                        name="private_host_feedback"
                        rows="2"
                        maxlength="1000"
                        class=(input)
                    ></textarea>
                </label>
                <button
                    type="submit"
                    class="h-11 rounded-full bg-primary px-6 text-sm font-medium text-primary-foreground"
                >
                    (t!(review_submit))
                </button>
            </form>
        </div>
    })
}

/// The review form for a verified stay (`?token=` from the post-stay email).
#[page("/{locale}/reviews/submit")]
pub async fn review_page(cx: &Cx) -> Result<impl View> {
    let token = parse_query_params::<TokenQuery>(cx)
        .ok()
        .and_then(|q| q.token)
        .unwrap_or_default();
    let info = token_info(&token).await?;
    Ok(view! { review_form(info: info, token: token, error: None) })
}

/// Submits the review to `listing_api`.
#[page(POST "/{locale}/reviews/submit")]
pub async fn review_submit(
    cx: &Cx,
    /// The review form.
    Form(form): Form<ReviewForm>,
) -> Result<impl View> {
    let info = token_info(&form.token).await?;
    let ratings = [
        form.cleanliness_rating,
        form.accuracy_rating,
        form.location_rating,
        form.value_rating,
    ];
    let error = if ratings.iter().any(|r| !(1..=5).contains(r)) {
        plain(cx, t!(review_error_ratings))
    } else {
        let request = NewReviewRequest {
            token: form.token.clone(),
            cleanliness_rating: form.cleanliness_rating,
            accuracy_rating: form.accuracy_rating,
            location_rating: form.location_rating,
            value_rating: form.value_rating,
            public_review_text: Some(form.public_review_text.trim().to_string())
                .filter(|t| !t.is_empty()),
            private_host_feedback: Some(form.private_host_feedback.trim().to_string())
                .filter(|t| !t.is_empty()),
        };
        match common::app_client::submit_review(&form.token, &request).await {
            Ok(()) => return Err(see_other(path(cx, "/reviews/success")).into()),
            Err(e) => {
                tracing::info!("review rejected: {e}");
                plain(cx, t!(review_error_save))
            }
        }
    };
    let token = form.token;
    Ok(view! { review_form(info: info, token: token, error: Some(error)) })
}

/// Thank-you page after a review.
#[page("/{locale}/reviews/success")]
pub async fn review_success(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="mx-auto max-w-xl space-y-4 py-10 text-center">
            <h1 class="font-serif text-[clamp(28px,4vw,40px)]">
                (t!(review_thanks))
            </h1>
            <p class="text-muted-foreground">
                (t!(review_thanks_body))
            </p>
            <div class="flex justify-center gap-3">
                <a
                    href=(path(cx, "/listings"))
                    class="inline-flex h-11 items-center rounded-full bg-primary px-6 text-sm font-medium text-primary-foreground no-underline"
                >
                    (t!(review_explore))
                </a>
                <a
                    href=(path(cx, "/bookings"))
                    class="inline-flex h-11 items-center rounded-full border border-border px-6 text-sm font-medium no-underline"
                >
                    (t!(review_my_bookings))
                </a>
            </div>
        </div>
    })
}

#[cfg(test)]
mod reviews_l10n_tests {
    use super::*;
    use chrono::{NaiveDate, Utc};
    use topcoat::view::ViewExt;

    fn info() -> ReviewTokenInfoResponse {
        ReviewTokenInfoResponse {
            is_valid: true,
            listing_name: "Sea Grape".to_string(),
            guest_first_name: "Ada".to_string(),
            check_in: NaiveDate::from_ymd_opt(2026, 12, 5).unwrap_or_default(),
            check_out: NaiveDate::from_ymd_opt(2026, 12, 9).unwrap_or_default(),
            expires_at: Utc::now(),
            error_code: None,
        }
    }

    /// The review form under `/fr`: French labels and dates, and a prefixed
    /// POST target.
    #[tokio::test]
    async fn the_review_form_speaks_french() -> std::result::Result<(), Box<dyn std::error::Error>>
    {
        let cx = &crate::l10n::test_cx("fr");
        let html = view! { review_form(info: info(), token: "tok".to_string(), error: None) }
            .first()
            .await
            .map_err(|e| format!("render failed: {e}"))?
            .render(cx);
        for expected in [
            "Évaluez votre séjour",
            "Propreté",
            "5 déc. 2026",
            r#"action="/fr/reviews/submit""#,
            "étoiles pour Propreté",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        Ok(())
    }
}
