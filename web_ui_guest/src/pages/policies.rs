//! Policy pages linked from the footer: terms, cancellation, privacy and
//! house rules. Their text is a DRAFT PLACEHOLDER (spec-122 decision 2):
//! each page says so on screen until the owner supplies the real wording.
//!
//! The pages are translated (spec 108 FR-15). In `es` and `fr` they open
//! with a notice that the English version is the official, legally binding
//! text, linking to the same page under `/en`.

use common::locale::SupportedLocale;
use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, component, view},
};
use web_ui_common::l10n::{localized, plain};

use crate::l10n::{active, t};
use crate::seo::titles;

/// The four policy pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Terms of booking and use.
    Terms,
    /// Cancellation and refunds.
    Cancellation,
    /// Privacy.
    Privacy,
    /// House rules.
    HouseRules,
}

/// A policy's translated texts: title, summary and (heading, text) sections.
struct PolicyText {
    title: String,
    summary: String,
    sections: Vec<(String, String)>,
}

impl Policy {
    /// The page's path without the locale prefix.
    pub fn path(self) -> &'static str {
        match self {
            Self::Terms => "/terms", // l10n-allow: only joined under a locale
            Self::Cancellation => "/cancellation-policy", // l10n-allow: only joined under a locale
            Self::Privacy => "/privacy-policy", // l10n-allow: only joined under a locale
            Self::HouseRules => "/house-rules", // l10n-allow: only joined under a locale
        }
    }

    fn text(self, cx: &Cx) -> PolicyText {
        let p = |translation| plain(cx, translation);
        let (title, summary, sections) = match self {
            Self::Terms => (
                t!(policy_terms_title),
                t!(policy_terms_summary),
                [
                    (t!(policy_terms_s1_heading), t!(policy_terms_s1_text)),
                    (t!(policy_terms_s2_heading), t!(policy_terms_s2_text)),
                    (t!(policy_terms_s3_heading), t!(policy_terms_s3_text)),
                ],
            ),
            Self::Cancellation => (
                t!(policy_cancel_title),
                t!(policy_cancel_summary),
                [
                    (t!(policy_cancel_s1_heading), t!(policy_cancel_s1_text)),
                    (t!(policy_cancel_s2_heading), t!(policy_cancel_s2_text)),
                    (t!(policy_cancel_s3_heading), t!(policy_cancel_s3_text)),
                ],
            ),
            Self::Privacy => (
                t!(policy_privacy_title),
                t!(policy_privacy_summary),
                [
                    (t!(policy_privacy_s1_heading), t!(policy_privacy_s1_text)),
                    (t!(policy_privacy_s2_heading), t!(policy_privacy_s2_text)),
                    (t!(policy_privacy_s3_heading), t!(policy_privacy_s3_text)),
                ],
            ),
            Self::HouseRules => (
                t!(policy_rules_title),
                t!(policy_rules_summary),
                [
                    (t!(policy_rules_s1_heading), t!(policy_rules_s1_text)),
                    (t!(policy_rules_s2_heading), t!(policy_rules_s2_text)),
                    (t!(policy_rules_s3_heading), t!(policy_rules_s3_text)),
                ],
            ),
        };
        PolicyText {
            title: p(title),
            summary: p(summary),
            sections: sections
                .into_iter()
                .map(|(heading, text)| (p(heading), p(text)))
                .collect(),
        }
    }
}

/// A policy page: title, the official-English notice outside `en`, a draft
/// notice, and its sections.
#[component]
async fn policy_page(
    cx: &Cx,
    /// Which policy.
    policy: Policy,
) -> Result<impl View> {
    let text = policy.text(cx);
    let official = (active(cx) != SupportedLocale::En).then(|| localized("/en", policy.path()));
    Ok(view! {
        <article class="mx-auto max-w-3xl space-y-8">
            <header class="space-y-3">
                <p class="text-xs font-medium tracking-[0.22em] text-primary uppercase">
                    (t!(policy_eyebrow))
                </p>
                <h1 class="font-serif text-[clamp(36px,5vw,56px)] leading-tight">(text.title)</h1>
                <p class="text-lg text-muted-foreground">(text.summary)</p>
            </header>
            if let Some(href) = official {
                <p
                    data-testid="policy-official-english"
                    role="note"
                    class="rounded-lg border border-border bg-chip px-4 py-3 text-sm"
                >
                    (t!(policy_official_english))
                    " "
                    <a href=(href) hreflang="en" lang="en">(t!(policy_official_link))</a>
                </p>
            }
            <p
                data-testid="policy-draft-notice"
                role="note"
                class="rounded-lg border border-border bg-chip px-4 py-3 text-sm"
            >
                (t!(policy_draft_notice))
            </p>
            for (heading, body) in text.sections {
                <section class="space-y-2">
                    <h2 class="font-serif text-2xl">(heading)</h2>
                    <p class="leading-relaxed text-muted-foreground">(body)</p>
                </section>
            }
        </article>
    })
}

/// Terms of booking and use.
#[page("/{locale}/terms", with(titles::metadata(titles::TERMS)))]
pub async fn terms_page(cx: &Cx) -> Result<impl View> {
    let _ = cx;
    Ok(view! { policy_page(policy: Policy::Terms) })
}

/// Cancellation and refunds.
#[page(
    "/{locale}/cancellation-policy",
    with(titles::metadata(titles::CANCELLATION))
)]
pub async fn cancellation_policy_page(cx: &Cx) -> Result<impl View> {
    let _ = cx;
    Ok(view! { policy_page(policy: Policy::Cancellation) })
}

/// Privacy.
#[page("/{locale}/privacy-policy", with(titles::metadata(titles::PRIVACY)))]
pub async fn privacy_policy_page(cx: &Cx) -> Result<impl View> {
    let _ = cx;
    Ok(view! { policy_page(policy: Policy::Privacy) })
}

/// House rules.
#[page("/{locale}/house-rules", with(titles::metadata(titles::HOUSE_RULES)))]
pub async fn house_rules_page(cx: &Cx) -> Result<impl View> {
    let _ = cx;
    Ok(view! { policy_page(policy: Policy::HouseRules) })
}

#[cfg(test)]
mod policies_tests {
    use super::*;
    use topcoat::view::ViewExt;

    async fn render(code: &str, policy: Policy) -> std::result::Result<String, String> {
        let cx = &crate::l10n::test_cx(code);
        view! { policy_page(policy: policy) }
            .first()
            .await
            .map(|v| v.render(cx))
            .map_err(|e| e.to_string())
    }

    const ALL: [Policy; 4] = [
        Policy::Terms,
        Policy::Cancellation,
        Policy::Privacy,
        Policy::HouseRules,
    ];

    /// FR-15: es and fr link to the binding English text of the same page;
    /// en has no such notice.
    #[tokio::test]
    async fn policies_point_to_the_official_english_text() -> std::result::Result<(), String> {
        for policy in ALL {
            let en = render("en", policy).await?;
            assert!(!en.contains("policy-official-english"), "{en}");
            for code in ["es", "fr"] {
                let html = render(code, policy).await?;
                assert!(html.contains("policy-official-english"), "{code}: {html}");
                assert!(
                    html.contains(&format!(r#"href="/en{}""#, policy.path())),
                    "{code}: {html}"
                );
            }
        }
        Ok(())
    }

    /// The policy text itself is translated.
    #[tokio::test]
    async fn policies_are_translated() -> std::result::Result<(), String> {
        for policy in ALL {
            let en = render("en", policy).await?;
            let fr = render("fr", policy).await?;
            assert_ne!(en, fr);
        }
        let fr = render("fr", Policy::HouseRules).await?;
        assert!(fr.contains("Règlement intérieur"), "{fr}");
        let es = render("es", Policy::Privacy).await?;
        assert!(es.contains("Política de privacidad"), "{es}");
        Ok(())
    }
}
