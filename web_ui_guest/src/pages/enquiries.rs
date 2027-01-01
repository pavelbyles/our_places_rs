//! Enquiries (#105): a guest asks the host a question with dates and a guest
//! count, and the reply continues in one thread with the host.

use chrono::NaiveDate;
use common::app_client::booking_requests::{
    api_error_code, create_enquiry, get_conversation_messages, get_enquiry, mark_conversation_read,
    post_conversation_message,
};
use common::booking_request::{CreateEnquiryBody, EnquiryStatus};
use common::models::{BookingMessageResponse, ListingDetails, MessageSenderRole};
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{not_found, see_other},
        page, parse_query_params, path_param,
    },
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{get_api_client, session::GuestSession};
use web_ui_common::components::chat::{chat_bubble, chat_thread};

use crate::l10n::{active, error_text, path, t};
use crate::pages::bookings::stay_line;
use crate::support::{display_currency, guest, guests_or_default, jamaica_today, service_token};
use topcoat::l10n::DateTimeStyle;
use web_ui_common::components::domain::price_breakdown::stay_refusal_text;
use web_ui_common::l10n::{fmt, plain};

path_param!(slug);
path_param!(id);

/// What to tell the guest, in their language, when an enquiry or request
/// call is refused.
pub fn friendly_error(cx: &Cx, err: &anyhow::Error) -> String {
    let code = api_error_code(err);
    match code {
        Some(code) if code.starts_with("INVALID_") => {
            common::availability::stay_refusal_message_in_error(&format!(r#"{{"code":"{code}"}}"#))
                .map_or_else(
                    || plain(cx, t!(enq_error_check_stay)),
                    |english| stay_refusal_text(cx, code, &english),
                )
        }
        code => error_text(cx, code, &plain(cx, t!(error_generic))),
    }
}

/// The guest's view of one message.
#[component]
pub async fn thread_message(
    cx: &Cx,
    /// The message.
    message: BookingMessageResponse,
) -> Result<impl View> {
    let mine = message.sender_role == MessageSenderRole::Guest;
    let sent_at = fmt::date_time(
        active(cx),
        message.created_at.naive_utc(),
        DateTimeStyle::Medium,
        DateTimeStyle::Short,
    );
    Ok(view! {
        chat_bubble(
            sender: message.sender_name.clone(),
            sent_at: sent_at,
            text: message.message_text.clone(),
            mine: mine,
            attrs: topcoat::view::attributes! { id=(format!("msg-{}", message.id)) }
        )
    })
}

/// A conversation with its reply form. `action` is where replies post.
#[component]
pub async fn conversation_panel(
    cx: &Cx,
    /// The thread, oldest first.
    messages: Vec<BookingMessageResponse>,
    /// Where replies post.
    action: String,
) -> Result<impl View> {
    Ok(view! {
        <section aria-label=(t!(msg_heading)) class="space-y-3">
            <h2 class="font-serif text-2xl">(t!(enq_messages))</h2>
            chat_thread(
                attrs: topcoat::view::attributes! {
                    id="messages-list"
                    class="rounded-[var(--radius-surface,16px)] border border-border bg-card p-4"
                },
                if messages.is_empty() {
                    <p class="text-sm text-muted-foreground">(t!(msg_none))</p>
                }
                for message in messages {
                    thread_message(message: message)
                }
            )
            <form
                method="post"
                action=(action.clone())
                hx-post=(action)
                hx-target="#messages-list"
                hx-swap="beforeend"
                data-reset-on-success=""
                class="flex gap-2"
            >
                <label for="message-text" class="sr-only">(t!(msg_label))</label>
                <input
                    id="message-text"
                    name="message_text"
                    required=(true)
                    maxlength="2000"
                    autocomplete="off"
                    placeholder=(t!(enq_placeholder))
                    class="h-11 flex-1 rounded-full border border-border bg-card px-4 text-sm"
                />
                <button
                    type="submit"
                    class="h-11 rounded-full bg-primary px-6 text-sm font-medium text-primary-foreground"
                >
                    (t!(msg_send))
                </button>
            </form>
        </section>
    })
}

/// Loads a conversation's messages as the guest, marking the host's read.
pub async fn load_thread(conversation_id: Uuid, token: &str) -> Vec<BookingMessageResponse> {
    match get_conversation_messages(conversation_id, token).await {
        Ok(thread) => {
            if thread.unread_count > 0
                && let Err(e) = mark_conversation_read(conversation_id, token).await
            {
                tracing::warn!(%conversation_id, "failed to mark messages read: {e}");
            }
            thread.messages
        }
        Err(e) => {
            tracing::warn!(%conversation_id, "thread unavailable: {e}");
            Vec::new()
        }
    }
}

/// Reply form fields.
#[derive(Deserialize)]
pub struct ReplyForm {
    /// The message text.
    pub message_text: String,
}

/// Posts a reply. A plain (non-HTMX) post is answered with a redirect to
/// `back`; HTMX gets the outcome to render with [`reply_result`].
pub async fn post_reply(
    cx: &Cx,
    conversation_id: Uuid,
    token: &str,
    text: &str,
    back: String,
) -> Result<std::result::Result<BookingMessageResponse, String>> {
    let text = text.trim().to_string();
    let sent = if text.is_empty() {
        Err(plain(cx, t!(msg_error_empty)))
    } else {
        post_conversation_message(conversation_id, &text, token)
            .await
            .map_err(|e| friendly_error(cx, &e))
    };
    if !topcoat::htmx::hx_request(cx) {
        return Err(see_other(back).into());
    }
    Ok(sent)
}

/// The new bubble to append, or why the message wasn't sent.
#[component]
pub async fn reply_result(
    cx: &Cx,
    /// The posted message, or why it wasn't sent.
    sent: std::result::Result<BookingMessageResponse, String>,
) -> Result<impl View> {
    Ok(view! {
        match sent {
            Ok(message) => {
                thread_message(message: message)
            }
            Err(error) => {
                <p role="alert" class="text-sm text-destructive">(error)</p>
            }
        }
    })
}

#[derive(Deserialize, Default)]
struct EnquireQuery {
    check_in: Option<NaiveDate>,
    check_out: Option<NaiveDate>,
    guests: Option<u32>,
    /// A service the guest asked about from the listing page.
    topic: Option<String>,
}

/// Longest topic carried into the enquiry message, in characters.
const MAX_TOPIC_CHARS: usize = 80;

/// The message an enquiry starts with when the guest came from "Ask us to
/// arrange" on a listing: empty without a topic.
pub fn topic_message(cx: &Cx, topic: Option<&str>) -> String {
    topic
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(MAX_TOPIC_CHARS).collect::<String>())
        .map(|topic| plain(cx, t!(enq_topic_message, topic: topic)))
        .unwrap_or_default()
}

/// Enquiry form fields.
#[derive(Deserialize)]
pub struct EnquiryForm {
    /// Check-in date asked about.
    pub check_in: NaiveDate,
    /// Check-out date asked about.
    pub check_out: NaiveDate,
    /// Guests asked about.
    pub guests: u32,
    /// The question.
    pub message: String,
}

async fn active_listing(cx: &Cx, slug: &str) -> Result<ListingDetails> {
    get_api_client(cx)
        .get_listing_by_id(slug, None)
        .await
        .ok()
        .filter(|d| d.listing.is_active)
        .ok_or_else(|| not_found().into())
}

#[component]
async fn enquiry_form(
    cx: &Cx,
    details: ListingDetails,
    check_in: String,
    check_out: String,
    guests: u32,
    message: String,
    error: Option<String>,
) -> Result<impl View> {
    let label = "block text-xs font-semibold tracking-wide text-muted-foreground uppercase";
    let input = "mt-1 block h-11 w-full rounded-lg border border-border bg-card px-3 text-sm text-foreground normal-case tracking-normal font-normal";
    let slug = details.listing.slug.clone();
    let action = path(cx, &format!("/listings/{slug}/enquire"));
    let listing_href = path(cx, &format!("/listings/{slug}"));
    let intro = plain(cx, t!(enq_intro, listing: details.listing.name.as_str()));
    let max_guests = details.listing.max_guests.max(1);
    let today = jamaica_today().to_string();
    Ok(view! {
        <div class="mx-auto max-w-2xl space-y-6">
            <div class="space-y-1">
                <a href=(listing_href) class="text-sm">(t!(enq_back_listing))</a>
                <h1 class="font-serif text-[clamp(28px,4vw,40px)]">
                    (t!(enq_heading))
                </h1>
                <p class="text-sm text-muted-foreground">
                    (intro)
                </p>
            </div>
            if let Some(error) = error {
                <div
                    id="enquiry-error"
                    role="alert"
                    class="rounded-lg border border-destructive p-4 text-sm text-destructive"
                >
                    (error)
                </div>
            }
            <form
                id="enquiry-form"
                method="post"
                action=(action)
                class="space-y-4 rounded-[var(--radius-surface,16px)] border border-border bg-card p-6"
            >
                <div class="grid gap-3 sm:grid-cols-3">
                    <label class=(label)>
                        (t!(enq_check_in))
                        <input
                            id="enquiry-check-in"
                            type="text"
                            data-date-picker=""
                            placeholder="yyyy-mm-dd"
                            pattern="\\d{4}-\\d{2}-\\d{2}"
                            name="check_in"
                            min=(today.clone())
                            required=(true)
                            value=(check_in)
                            class=(input)
                        />
                    </label>
                    <label class=(label)>
                        (t!(enq_check_out))
                        <input
                            id="enquiry-check-out"
                            type="text"
                            data-date-picker=""
                            placeholder="yyyy-mm-dd"
                            pattern="\\d{4}-\\d{2}-\\d{2}"
                            name="check_out"
                            min=(today)
                            required=(true)
                            value=(check_out)
                            class=(input)
                        />
                    </label>
                    <label class=(label)>
                        (t!(enq_guests))
                        <input
                            id="enquiry-guests"
                            type="number"
                            name="guests"
                            min="1"
                            max=(max_guests.to_string())
                            required=(true)
                            value=(guests.to_string())
                            class=(input)
                        />
                    </label>
                </div>
                <label class=(label) for="enquiry-message">
                    (t!(enq_question))
                    <textarea
                        id="enquiry-message"
                        name="message"
                        rows="5"
                        required=(true)
                        maxlength="2000"
                        class=(format!("{input} h-auto py-2"))
                    >
                        (message)
                    </textarea>
                </label>
                <button
                    id="enquiry-submit"
                    type="submit"
                    class="h-11 w-full rounded-[var(--radius-control,10px)] bg-primary text-[15px] font-medium text-primary-foreground"
                >
                    (t!(enq_send))
                </button>
            </form>
        </div>
    })
}

/// The enquiry form, prefilled with the stay chosen on the listing page.
#[page("/{locale}/listings/{slug}/enquire")]
pub async fn enquire_page(cx: &Cx) -> Result<impl View> {
    guest(cx).await?;
    let details = active_listing(cx, slug(cx)).await?;
    let q = parse_query_params::<EnquireQuery>(cx).unwrap_or_default();
    Ok(view! {
        enquiry_form(
            details: details,
            check_in: q.check_in.map(|d| d.to_string()).unwrap_or_default(),
            check_out: q.check_out.map(|d| d.to_string()).unwrap_or_default(),
            guests: guests_or_default(q.guests),
            message: topic_message(cx, q.topic.as_deref()),
            error: None
        )
    })
}

/// Sends the enquiry, then shows its thread.
#[page(POST "/{locale}/listings/{slug}/enquire")]
pub async fn enquire_submit(
    cx: &Cx,
    /// The enquiry form.
    Form(form): Form<EnquiryForm>,
) -> Result<impl View> {
    let guest = guest(cx).await?;
    let details = active_listing(cx, slug(cx)).await?;
    let token = service_token(cx, &guest)?;
    let currency = display_currency(cx)
        .await
        .unwrap_or_else(|| details.listing.base_currency.clone());
    let body = CreateEnquiryBody {
        listing_id: details.listing.id,
        check_in: form.check_in,
        check_out: form.check_out,
        guests: form.guests,
        currency,
        message: form.message.trim().to_string(),
    };
    match create_enquiry(&body, &token).await {
        Ok(enquiry) => {
            let enquiry_id = enquiry.id;
            Err(see_other(path(cx, &format!("/requests/enquiries/{enquiry_id}"))).into())
        }
        Err(e) => {
            tracing::info!(
                code = api_error_code(&e).unwrap_or("none"),
                "enquiry refused"
            );
            Ok(view! {
                enquiry_form(
                    details: details,
                    check_in: form.check_in.to_string(),
                    check_out: form.check_out.to_string(),
                    guests: form.guests,
                    message: form.message.clone(),
                    error: Some(friendly_error(cx, &e))
                )
            })
        }
    }
}

/// The checkout link that turns an enquiry into a request to book.
pub fn request_from_enquiry_href(
    cx: &Cx,
    slug: &str,
    e: &common::booking_request::EnquiryResponse,
) -> String {
    path(cx, &format!("/checkout/{slug}"))
        + &format!(
            "?check_in={}&check_out={}&guests={}&enquiry_id={}",
            e.check_in, e.check_out, e.guests, e.id
        )
}

async fn own_enquiry(
    cx: &Cx,
    guest: &GuestSession,
) -> Result<(common::booking_request::EnquiryResponse, String)> {
    let id: Uuid = id(cx).parse().map_err(|_| not_found())?;
    let token = service_token(cx, guest)?;
    let enquiry = get_enquiry(id, &token).await.map_err(|_| not_found())?;
    if enquiry.guest_id != guest.user_id {
        return Err(not_found().into());
    }
    Ok((enquiry, token))
}

/// An enquiry and its thread, with the way on to a request to book.
#[page("/{locale}/requests/enquiries/{id}")]
pub async fn enquiry_page(cx: &Cx) -> Result<impl View> {
    let guest = guest(cx).await?;
    let (enquiry, token) = own_enquiry(cx, &guest).await?;
    let details = get_api_client(cx)
        .get_listing_by_id(&enquiry.listing_id.to_string(), None)
        .await
        .map_err(|_| not_found())?;
    let messages = load_thread(enquiry.conversation_id, &token).await;
    let open = enquiry.status == EnquiryStatus::Open;
    let request_href = request_from_enquiry_href(cx, &details.listing.slug, &enquiry);
    let enquiry_id = enquiry.id;
    let action = path(cx, &format!("/requests/enquiries/{enquiry_id}/messages"));
    let heading = plain(
        cx,
        t!(enq_your_question, listing: details.listing.name.as_str()),
    );
    let stay = stay_line(cx, enquiry.check_in, enquiry.check_out, enquiry.guests);
    Ok(view! {
        <div class="mx-auto max-w-3xl space-y-6">
            <div class="space-y-1">
                <a href=(path(cx, "/requests")) class="text-sm">(t!(enq_back_requests))</a>
                <h1 class="font-serif text-[clamp(28px,4vw,40px)]">
                    (heading)
                </h1>
                <p class="text-sm text-muted-foreground">
                    (stay)
                </p>
                <span
                    id="enquiry-status"
                    class="inline-flex rounded-full border border-border px-3 py-1 text-xs font-medium"
                >
                    (if open { t!(enq_status_open) } else { t!(enq_status_closed) })
                </span>
            </div>
            if open && details.listing.booking_mode.allows_request() {
                <a
                    id="enquiry-request-cta"
                    href=(request_href)
                    class="inline-flex h-11 items-center rounded-[var(--radius-control,10px)] bg-primary px-6 text-[15px] font-medium text-primary-foreground no-underline"
                >
                    (t!(enq_request_cta))
                </a>
            }
            conversation_panel(messages: messages, action: action)
        </div>
    })
}

/// Posts a reply to an enquiry's thread.
#[page(POST "/{locale}/requests/enquiries/{id}/messages")]
pub async fn enquiry_reply(
    cx: &Cx,
    /// The reply form.
    Form(form): Form<ReplyForm>,
) -> Result<impl View> {
    let guest = guest(cx).await?;
    let (enquiry, token) = own_enquiry(cx, &guest).await?;
    let enquiry_id = enquiry.id;
    let back = path(cx, &format!("/requests/enquiries/{enquiry_id}"));
    let sent = post_reply(
        cx,
        enquiry.conversation_id,
        &token,
        &form.message_text,
        back,
    )
    .await?;
    Ok(view! { reply_result(sent: sent) })
}

#[cfg(test)]
mod enquiry_pages {
    use super::*;
    use common::app_client::booking_requests::ApiCallError;
    use common::booking_request::RequestRefusal;

    fn refused(code: &str) -> anyhow::Error {
        ApiCallError::from_body(409, &format!(r#"{{"code":"{code}","message":"raw"}}"#)).into()
    }

    #[test]
    fn enquiry_pages_refusals_read_as_plain_english() {
        let cx = &crate::l10n::test_cx("en");
        assert_eq!(
            friendly_error(cx, &refused("OWN_LISTING")),
            RequestRefusal::OwnListing.message()
        );
        assert!(friendly_error(cx, &refused("LISTING_UNAVAILABLE")).contains("no longer taking"));
        assert!(friendly_error(cx, &anyhow::anyhow!("boom")).contains("try again"));
        assert!(!friendly_error(cx, &refused("INVALID_STAY_DATES")).is_empty());
    }

    #[test]
    fn enquiry_pages_refusals_are_translated() {
        let cx = &crate::l10n::test_cx("fr");
        for err in [
            refused("OWN_LISTING"),
            refused("LISTING_UNAVAILABLE"),
            refused("SOMETHING_NEW"),
            anyhow::anyhow!("boom"),
        ] {
            let text = friendly_error(cx, &err);
            assert!(!text.is_empty());
            assert!(!text.contains("raw"), "{text}");
            assert!(!text.contains("Please"), "{text}");
        }
    }

    #[test]
    fn enquiry_pages_a_request_from_an_enquiry_keeps_its_stay() {
        let enquiry = common::booking_request::EnquiryResponse {
            id: Uuid::nil(),
            conversation_id: Uuid::nil(),
            listing_id: Uuid::nil(),
            guest_id: Uuid::nil(),
            check_in: NaiveDate::from_ymd_opt(2030, 8, 1).unwrap_or_default(),
            check_out: NaiveDate::from_ymd_opt(2030, 8, 4).unwrap_or_default(),
            guests: 6,
            currency: "USD".into(),
            status: EnquiryStatus::Open,
            closed_reason: None,
            first_response_at: None,
            created_at: chrono::Utc::now(),
            host_estimate: None,
        };
        assert_eq!(
            request_from_enquiry_href(&crate::l10n::test_cx("es"), "sea-grape", &enquiry),
            format!(
                "/es/checkout/sea-grape?check_in=2030-08-01&check_out=2030-08-04&guests=6&enquiry_id={}",
                Uuid::nil()
            )
        );
    }
}

#[cfg(test)]
mod topic_tests {
    use super::topic_message;

    #[test]
    fn a_topic_starts_the_message() {
        let cx = &crate::l10n::test_cx("en");
        assert_eq!(
            topic_message(cx, Some(" Airport transfer ")),
            "I'd like to arrange: Airport transfer."
        );
        assert_eq!(topic_message(cx, Some("  ")), "");
        assert_eq!(topic_message(cx, None), "");
        let long = "x".repeat(200);
        assert_eq!(
            topic_message(cx, Some(&long)).chars().count(),
            "I'd like to arrange: .".len() + 80
        );
        let es = &crate::l10n::test_cx("es");
        assert_eq!(
            topic_message(es, Some("Chef")),
            "Me gustaría organizar: Chef."
        );
    }

    /// The enquiry form under `/es` posts to its prefixed route.
    #[tokio::test]
    async fn the_enquiry_form_speaks_spanish() -> std::result::Result<(), Box<dyn std::error::Error>>
    {
        use super::{ListingDetails, enquiry_form};
        use topcoat::view::{ViewExt, view};
        let cx = &crate::l10n::test_cx("es");
        let details: ListingDetails = serde_json::from_value(serde_json::json!({
            "listing": {
                "id": "0190a0a0-0000-7000-8000-000000000001",
                "user_id": "0190a0a0-0000-7000-8000-000000000002",
                "name": "Villa Azure",
                "description": "Sea views.",
                "listing_structure": "Villa",
                "country": "Jamaica",
                "city": "Negril",
                "is_active": true,
                "added_at": "2026-01-01T00:00:00Z",
                "max_guests": 6, "bedrooms": 3, "beds": 4,
                "full_bathrooms": 2, "half_bathrooms": 1,
                "price_per_night": "450.00",
                "base_currency": "USD", "slug": "villa-azure",
                "minimum_stay": 2, "days_between_bookings": 0
            },
            "images": []
        }))
        .map_err(|e| format!("fixture: {e}"))?;
        let html = view! {
            enquiry_form(
                details: details,
                check_in: String::new(),
                check_out: String::new(),
                guests: 2,
                message: String::new(),
                error: None
            )
        }
        .first()
        .await
        .map_err(|e| format!("render failed: {e}"))?
        .render(cx);
        assert!(html.contains("Pregunta al anfitrión"), "{html}");
        assert!(
            html.contains(r#"action="/es/listings/villa-azure/enquire""#),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/es/listings/villa-azure""#),
            "{html}"
        );
        Ok(())
    }
}
