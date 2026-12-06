use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, view},
};

use crate::l10n::t;
use crate::seo::titles;

/// About Our Places.
#[page("/{locale}/about", with(titles::metadata(titles::ABOUT)))]
pub async fn about_page(cx: &Cx) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        <article class="mx-auto max-w-3xl space-y-8">
            <h1 class="font-serif text-[clamp(36px,5vw,56px)] leading-tight">
                (t!(about_title))
            </h1>
            <p class="text-lg text-muted-foreground">
                (t!(about_lede))
            </p>
            <div class="grid gap-8 sm:grid-cols-3">
                <section class="space-y-2">
                    <h2 class="font-medium">(t!(about_direct_title))</h2>
                    <p class="text-sm text-muted-foreground">
                        (t!(about_direct_body))
                    </p>
                </section>
                <section class="space-y-2">
                    <h2 class="font-medium">(t!(about_reviews_title))</h2>
                    <p class="text-sm text-muted-foreground">
                        (t!(about_reviews_body))
                    </p>
                </section>
                <section class="space-y-2">
                    <h2 class="font-medium">(t!(about_prices_title))</h2>
                    <p class="text-sm text-muted-foreground">
                        (t!(about_prices_body))
                    </p>
                </section>
            </div>
        </article>
    })
}
