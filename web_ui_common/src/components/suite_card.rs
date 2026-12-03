//! Room-by-room suites on the listing page (spec-122 §2.3): a photo with a
//! slow hover zoom, the suite name, bed setup, guests and bath, and chips for
//! its view and features.

use common::listing_details::SuiteItem;
use topcoat::context::Cx;
use topcoat::{
    Result,
    icon::iconify::iconify_icon,
    view::{View, attributes, component, view},
};

use crate::components::domain::responsive_image::{responsive_image, variant_srcset, variant_url};
use crate::components::svg_icon::svg_icon;

/// A resolved photo rendered inside a suite card and its lightbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiteCardPhoto {
    /// Base image URL (used by `responsive_image` and `variant_url` / `variant_srcset`).
    pub url: String,
    /// Accessible alt text (suite and photo context).
    pub alt: String,
    /// Optional host-authored photo caption shown in the lightbox.
    pub caption: Option<String>,
}

/// Suites shown before "Show all".
pub const SUITES_SHOWN: usize = 4;

/// "2 guests" / "1 guest".
fn guests(n: i32) -> String {
    match n {
        1 => "1 guest".to_string(),
        n => format!("{} guests", n.max(0)),
    }
}

/// One suite card. `photos` are the suite's resolved listing image URLs in
/// display order.
#[component]
pub async fn suite_card(
    cx: &Cx,
    /// The suite.
    suite: SuiteItem,
    /// The suite's resolved photos in display order.
    photos: Vec<SuiteCardPhoto>,
) -> Result<impl View> {
    let SuiteItem {
        name,
        bed_configuration,
        max_guests,
        features,
        en_suite,
        ..
    } = suite;
    let bath = en_suite
        .filter(|b| !b.trim().is_empty())
        .unwrap_or_else(|| "Shared bathroom".to_string());
    let photo_count = photos.len();
    let suite_name = name.clone();
    Ok(view! {
        <article
            data-suite=""
            class="group grid min-w-0 grid-rows-[auto_1fr] overflow-hidden rounded-[var(--radius-surface,16px)] border border-border bg-card text-card-foreground"
        >
            if photo_count == 0 {
                <div class="relative aspect-[3/2] overflow-hidden bg-photo-placeholder"></div>
            } else if photo_count == 1 {
                if let Some(p) = photos.into_iter().next() {
                    <div
                        data-lightbox-group="photo-viewer"
                        class="relative aspect-[3/2] overflow-hidden bg-photo-placeholder"
                    >
                        <button
                            type="button"
                            data-lightbox-index="0"
                            data-full-src=(variant_url(&p.url, "highres").unwrap_or_else(
                                || p.url.clone(),
                            ))
                            data-full-srcset=(variant_srcset(&p.url).unwrap_or_default())
                            data-alt=(p.alt.clone())
                            data-caption=(p.caption.unwrap_or_default())
                            aria-label=(format!("View {suite_name} photo full size"))
                            class="block size-full cursor-zoom-in overflow-hidden border-0 p-0"
                        >
                            responsive_image(
                                src: p.url,
                                alt: p.alt,
                                sizes: Some(
                                    "(min-width: 1024px) 400px, (min-width: 640px) 45vw, 92vw".to_string(

                                    ),
                                ),
                                attrs: attributes! {
                                    class="transition-transform duration-700 ease-out group-hover:scale-105 motion-reduce:transition-none"
                                }
                            )
                        </button>
                    </div>
                }
            } else {
                <div
                    data-carousel=""
                    class="relative aspect-[3/2] min-w-0 overflow-hidden bg-photo-placeholder"
                >
                    <div
                        data-carousel-track=""
                        data-lightbox-group="photo-viewer"
                        class="flex size-full snap-x snap-mandatory overflow-x-auto motion-safe:scroll-smooth [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
                    >
                        for (i, p) in photos.into_iter().enumerate() {
                            <button
                                type="button"
                                data-lightbox-index=(i.to_string())
                                data-full-src=(variant_url(&p.url, "highres").unwrap_or_else(
                                    || p.url.clone(),
                                ))
                                data-full-srcset=(variant_srcset(&p.url).unwrap_or_default())
                                data-alt=(p.alt.clone())
                                data-caption=(p.caption.unwrap_or_default())
                                aria-label=(format!(
                                    "View {} photo {} of {} full size",
                                    suite_name,
                                    i + 1,
                                    photo_count,
                                ))
                                class="relative block size-full shrink-0 snap-start cursor-zoom-in overflow-hidden border-0 p-0"
                            >
                                responsive_image(
                                    src: p.url,
                                    alt: p.alt,
                                    sizes: Some(
                                        "(min-width: 1024px) 400px, (min-width: 640px) 45vw, 92vw".to_string(

                                        ),
                                    ),
                                    attrs: attributes! {
                                        class="transition-transform duration-700 ease-out group-hover:scale-105 motion-reduce:transition-none"
                                    }
                                )
                            </button>
                        }
                    </div>
                    for (step, aria, side, symbol) in [
                        ("-1", "Previous suite photo", "left-2.5", "‹"),
                        ("1", "Next suite photo", "right-2.5", "›"),
                    ] {
                        <button
                            type="button"
                            hidden=""
                            data-carousel-step=(step)
                            aria-label=(aria)
                            class=(format!(
                                "absolute top-1/2 {side} z-10 flex size-8 -translate-y-1/2 items-center justify-center rounded-full bg-black/55 text-lg leading-none text-white hover:bg-black/75 disabled:opacity-40",
                            ))
                        >
                            (symbol)
                        </button>
                    }
                    <span
                        data-carousel-counter=""
                        class="pointer-events-none absolute right-2.5 bottom-2.5 rounded-full bg-black/65 px-2.5 py-0.5 text-xs font-medium text-white"
                    >
                        (format!("1 / {photo_count}"))
                    </span>
                </div>
            }
            <div class="grid content-start gap-3 px-5 pt-5 pb-6">
                <h3 class="font-serif text-[22px] leading-tight">(name)</h3>
                <p
                    class="flex flex-wrap gap-x-4 gap-y-1.5 text-[13px] text-muted-foreground"
                >
                    <span class="inline-flex items-center gap-1.5">
                        svg_icon(
                            data: iconify_icon!("lucide:bed-double"),
                            attrs: attributes! { class="size-4" }
                        )
                        (bed_configuration)
                    </span>
                    <span class="inline-flex items-center gap-1.5">
                        svg_icon(
                            data: iconify_icon!("lucide:users"),
                            attrs: attributes! { class="size-4" }
                        )
                        (guests(max_guests))
                    </span>
                    <span class="inline-flex items-center gap-1.5">
                        svg_icon(
                            data: iconify_icon!("lucide:bath"),
                            attrs: attributes! { class="size-4" }
                        )
                        (bath)
                    </span>
                </p>
                if !features.is_empty() {
                    <ul class="flex flex-wrap gap-1.5">
                        for feature in features {
                            <li class="rounded-full bg-chip px-2.5 py-0.5 text-xs">
                                (feature)
                            </li>
                        }
                    </ul>
                }
            </div>
        </article>
    })
}

/// The suites grid: the first four, then the rest behind "Show all N
/// suites" (a `<details>`, so it works without JavaScript).
#[component]
pub async fn suites_grid(
    cx: &Cx,
    /// Suites with their resolved photos, in host order.
    suites: Vec<(SuiteItem, Vec<SuiteCardPhoto>)>,
) -> Result<impl View> {
    let total = suites.len();
    let mut first = suites;
    let rest = first.split_off(first.len().min(SUITES_SHOWN));
    Ok(view! {
        <div data-testid="suites" class="grid gap-6 sm:grid-cols-2">
            for (suite, photos) in first {
                suite_card(suite: suite, photos: photos)
            }
        </div>
        if !rest.is_empty() {
            <details class="group/more">
                <summary
                    class="w-fit cursor-pointer list-none text-sm text-primary underline underline-offset-4 group-open/more:hidden"
                >
                    (format!("Show all {total} suites"))
                </summary>
                <div class="mt-6 grid gap-6 sm:grid-cols-2">
                    for (suite, photos) in rest {
                        suite_card(suite: suite, photos: photos)
                    }
                </div>
            </details>
        }
    })
}
