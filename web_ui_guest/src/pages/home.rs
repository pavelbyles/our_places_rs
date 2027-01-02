use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, component, view},
};
use web_client::{client::ListingSearchParams, get_api_client};
use web_ui_common::assets::HERO_IMAGE;
use web_ui_common::components::domain::{listing_card::ListingSummary, villa_card::villa_carousel};

use crate::l10n::{path, t};
use crate::support::{DEFAULT_GUESTS, display_currency, jamaica_today};
use web_ui_common::l10n::plain;

/// The hero's search form, which leads to `/listings`.
#[component]
async fn home_search_form(
    cx: &Cx,
    /// Today, the earliest date to offer.
    today: String,
    /// Display currency, kept across the search.
    currency: Option<String>,
) -> Result<impl View> {
    let field = "flex flex-col gap-1 px-4 py-2 text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "h-9 bg-transparent text-sm font-normal tracking-normal text-foreground normal-case outline-none";
    Ok(view! {
        <form
            method="get"
            action=(path(cx, "/listings"))
            role="search"
            aria-label=(plain(cx, t!(home_search_label)))
            class="absolute inset-x-4 bottom-4 grid items-center divide-divider rounded-[var(--radius-surface,16px)] bg-card shadow-xs md:inset-x-8 md:bottom-8 md:grid-cols-[minmax(0,2fr)_minmax(9.5rem,1fr)_minmax(9.5rem,1fr)_minmax(7.5rem,0.7fr)] lg:grid-cols-[minmax(0,2fr)_minmax(9.5rem,1fr)_minmax(9.5rem,1fr)_minmax(7.5rem,0.7fr)_auto] md:divide-x"
        >
            if let Some(currency) = currency {
                <input type="hidden" name="currency" value=(currency) />
            }
            <label class=(field)>
                (t!(home_search_where))
                <input
                    name="q"
                    placeholder=(plain(cx, t!(home_search_where_placeholder)))
                    class=(input)
                />
            </label>
            <label class=(field)>
                (t!(home_search_check_in))
                <input
                    type="text"
                    data-date-picker=""
                    placeholder="yyyy-mm-dd"
                    pattern="\\d{4}-\\d{2}-\\d{2}"
                    name="check_in"
                    min=(today.clone())
                    class=(input)
                />
            </label>
            <label class=(field)>
                (t!(home_search_check_out))
                <input
                    type="text"
                    data-date-picker=""
                    placeholder="yyyy-mm-dd"
                    pattern="\\d{4}-\\d{2}-\\d{2}"
                    name="check_out"
                    min=(today)
                    class=(input)
                />
            </label>
            <label class=(field)>
                (t!(home_search_guests))
                <input
                    type="number"
                    name="guests"
                    min="1"
                    value=(DEFAULT_GUESTS.to_string())
                    class=(input)
                />
            </label>
            // Its own row on tablets, so the fields keep their width in
            // every language; beside them from `lg`.
            <div class="p-2 md:col-span-4 lg:col-span-1">
                <button
                    type="submit"
                    class="h-11 w-full rounded-[var(--radius-control,10px)] bg-primary px-6 text-[15px] font-medium whitespace-nowrap text-primary-foreground"
                >
                    (t!(home_search_submit))
                </button>
            </div>
        </form>
    })
}

/// Home: hero with search, this season's stays, and the trust strip.
#[page("/{locale}")]
pub async fn home_page(cx: &Cx) -> Result<impl View> {
    let featured: Vec<ListingSummary> = get_api_client(cx)
        .search_listings(ListingSearchParams {
            per_page: Some(8),
            ..Default::default()
        })
        .await
        .unwrap_or_default()
        .iter()
        .map(ListingSummary::from)
        .collect();
    let today = jamaica_today().to_string();
    let currency = display_currency(cx).await;
    Ok(view! {
        <section class="grid gap-6 pb-10 md:grid-cols-2 md:items-end">
            <h1
                class="font-serif text-[clamp(48px,7vw,96px)] leading-[1.02] font-light tracking-[-0.025em]"
            >
                (t!(home_hero_title))
            </h1>
            <p class="text-lg text-muted-foreground">
                (t!(home_hero_lede))
            </p>
        </section>
        <section class="relative">
            <img
                src=(HERO_IMAGE)
                alt=(plain(cx, t!(home_hero_image_alt)))
                class="h-[560px] w-full rounded-[var(--radius-surface,16px)] bg-photo-placeholder object-cover"
            />
            home_search_form(today: today, currency: currency)
        </section>

        <section class="mt-28 space-y-8" aria-labelledby="season-heading">
            <div class="flex items-end justify-between">
                <h2
                    id="season-heading"
                    class="font-serif text-[40px] tracking-[-0.015em]"
                >
                    (t!(home_season_heading))
                </h2>
                <a href=(path(cx, "/listings")) class="text-sm font-medium">
                    (t!(home_view_all))
                </a>
            </div>
            villa_carousel(
                listings: featured,
                track_id: "featured-villas".to_string(),
                label: Some(plain(cx, t!(home_season_heading)))
            )
        </section>

        <section
            class="mt-32 border-t border-border pt-12"
            aria-labelledby="trust-heading"
        >
            <h2 id="trust-heading" class="font-serif text-[32px]">
                (t!(home_trust_heading))
            </h2>
            <ul class="mt-8 grid grid-cols-[repeat(auto-fit,minmax(260px,1fr))] gap-8">
                for (title, body) in [
                    (t!(home_perk_staff_title), t!(home_perk_staff_body)),
                    (t!(home_perk_reviews_title), t!(home_perk_reviews_body)),
                    (t!(home_perk_currency_title), t!(home_perk_currency_body)),
                ] {
                    <li class="space-y-2">
                        <h3 class="font-medium">(title)</h3>
                        <p class="text-sm text-muted-foreground">(body)</p>
                    </li>
                }
            </ul>
        </section>
    })
}

#[cfg(test)]
mod default_guests_tests {
    use super::*;
    use topcoat::view::ViewExt;

    async fn form(currency: Option<&str>) -> String {
        let cx = &Cx::default();
        let currency = currency.map(str::to_string);
        let rendered = view! {
            home_search_form(today: "2030-06-15".to_string(), currency: currency)
        }
        .first()
        .await;
        match rendered {
            Ok(handle) => handle.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    #[tokio::test]
    async fn the_form_defaults_to_one_guest_and_todays_date() {
        let out = form(None).await;
        assert!(out.contains(r#"name="guests" min="1" value="1""#), "{out}");
        assert!(out.contains(r#"name="check_in" min="2030-06-15""#), "{out}");
        assert!(
            out.contains(r#"name="check_out" min="2030-06-15""#),
            "{out}"
        );
        assert!(!out.contains(r#"name="currency""#), "{out}");
    }

    #[tokio::test]
    async fn a_chosen_currency_survives_the_search() {
        let out = form(Some("JMD")).await;
        assert!(
            out.contains(r#"type="hidden" name="currency" value="JMD""#),
            "{out}"
        );
    }
}
