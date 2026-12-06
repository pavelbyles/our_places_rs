use common::models::{BookingMessageResponse, BookingResponse, MessageSenderRole};
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{not_found, see_other},
        page, path_param,
    },
    view::{View, component, view},
};
use web_client::{get_api_client, session::GuestSession};
use web_ui_common::components::chat::{chat_bubble, chat_thread};

use crate::l10n::{active, path, t};
use crate::support::{guest, service_token};
use topcoat::l10n::DateTimeStyle;
use web_ui_common::l10n::{fmt, plain};

path_param!(code);

/// Message form fields.
#[derive(Deserialize)]
pub struct MessageForm {
    /// The message text.
    pub message_text: String,
}

/// Finds the booking by confirmation code (or ID) among the guest's own
/// bookings only; anything else is a 404.
async fn own_booking_by_code(cx: &Cx, guest: &GuestSession, code: &str) -> Result<BookingResponse> {
    let token = service_token(cx, guest)?;
    get_api_client(cx)
        .get_user_bookings_as(guest.user_id, &token)
        .await
        .map_err(web_client::app_error)?
        .into_iter()
        .find(|b| b.confirmation_code.eq_ignore_ascii_case(code) || b.id.to_string() == code)
        .ok_or_else(|| not_found().into())
}

fn bubble_parts(cx: &Cx, m: &BookingMessageResponse) -> (String, String, String, bool) {
    (
        m.sender_name.clone(),
        fmt::date_time(
            active(cx),
            m.created_at.naive_utc(),
            DateTimeStyle::Medium,
            DateTimeStyle::Short,
        ),
        m.message_text.clone(),
        m.sender_role == MessageSenderRole::Guest,
    )
}

#[component]
async fn message_bubble(cx: &Cx, message: BookingMessageResponse) -> Result<impl View> {
    let (sender, sent_at, text, mine) = bubble_parts(cx, &message);
    Ok(view! {
        chat_bubble(
            sender: sender,
            sent_at: sent_at,
            text: text,
            mine: mine,
            attrs: topcoat::view::attributes! { id=(format!("msg-{}", message.id)) }
        )
    })
}

/// The guest–host thread for one of the guest's bookings.
#[page("/{locale}/bookings/{code}/messages")]
pub async fn messages_page(cx: &Cx) -> Result<impl View> {
    let guest = guest(cx).await?;
    let booking = own_booking_by_code(cx, &guest, code(cx)).await?;
    let token = service_token(cx, &guest)?;
    let api = get_api_client(cx);
    let thread = api
        .get_booking_messages_as(booking.id, &token)
        .await
        .map_err(web_client::app_error)?;
    if thread.unread_count > 0
        && let Err(e) = api.mark_booking_messages_read_as(booking.id, &token).await
    {
        tracing::warn!("failed to mark messages read: {e}");
    }
    let status = booking.status.to_lowercase();
    let closed = status == "cancelled" || status == "refunded";
    let booking_code = booking.confirmation_code.clone();
    let action = path(cx, &format!("/bookings/{booking_code}/messages"));
    Ok(view! {
        <div class="mx-auto max-w-3xl space-y-6">
            <div class="space-y-1">
                <a href=(path(cx, "/bookings")) class="text-sm">(t!(msg_back))</a>
                <h1 class="font-serif text-[clamp(28px,4vw,40px)]">
                    (t!(msg_heading))
                </h1>
                <p class="text-sm text-muted-foreground">
                    (t!(msg_reservation))
                    " "
                    <span class="font-mono">(booking.confirmation_code.clone())</span>
                </p>
            </div>
            chat_thread(
                attrs: topcoat::view::attributes! {
                    id="messages-list"
                    class="rounded-[var(--radius-surface,16px)] border border-border bg-card p-4"
                },
                if thread.messages.is_empty() {
                    <p class="text-sm text-muted-foreground">(t!(msg_none))</p>
                }
                for message in thread.messages {
                    message_bubble(message: message)
                }
            )
            if closed {
                <p role="note" class="text-sm text-muted-foreground">
                    (t!(msg_closed))
                </p>
            } else {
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
                        placeholder=(t!(msg_placeholder))
                        class="h-11 flex-1 rounded-full border border-border bg-card px-4 text-sm"
                    />
                    <button
                        type="submit"
                        class="h-11 rounded-full bg-primary px-6 text-sm font-medium text-primary-foreground"
                    >
                        (t!(msg_send))
                    </button>
                </form>
            }
        </div>
    })
}

/// Sends a message. HTMX gets the new bubble to append; a plain form post
/// returns to the thread.
#[page(POST "/{locale}/bookings/{code}/messages")]
pub async fn send_message(
    cx: &Cx,
    /// The message form.
    Form(form): Form<MessageForm>,
) -> Result<impl View> {
    let guest = guest(cx).await?;
    let booking = own_booking_by_code(cx, &guest, code(cx)).await?;
    let token = service_token(cx, &guest)?;
    let text = form.message_text.trim().to_string();
    let sent = if text.is_empty() {
        Err(plain(cx, t!(msg_error_empty)))
    } else {
        get_api_client(cx)
            .send_booking_message_as(booking.id, &text, &token)
            .await
            .map_err(|e| {
                tracing::info!("message rejected: {e}");
                plain(cx, t!(msg_error_send))
            })
    };
    if !topcoat::htmx::hx_request(cx) {
        let booking_code = booking.confirmation_code;
        return Err(see_other(path(cx, &format!("/bookings/{booking_code}/messages"))).into());
    }
    Ok(view! {
        match sent {
            Ok(message) => {
                message_bubble(message: message)
            }
            Err(error) => {
                <p role="alert" class="text-sm text-destructive">(error)</p>
            }
        }
    })
}

#[cfg(test)]
mod messages_l10n_tests {
    use crate::l10n_tests::{
        SESSION_TOKEN, location, no_redirects, post_form, serve_with, sign_in,
    };
    use chrono::{TimeZone, Utc};
    use common::models::{BookingMessageResponse, BookingMessagesWrapper, MessageSenderRole};
    use uuid::Uuid;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn host_message(booking_id: Uuid) -> BookingMessageResponse {
        BookingMessageResponse {
            id: Uuid::from_u128(7),
            conversation_id: None,
            booking_id: Some(booking_id),
            enquiry_id: None,
            request_id: None,
            sender_id: Uuid::from_u128(8),
            sender_role: MessageSenderRole::Host,
            sender_name: "Marcia".to_string(),
            message_text: "Bienvenue <b>chez nous</b>".to_string(),
            read_at: None,
            created_at: Utc
                .with_ymd_and_hms(2026, 12, 5, 14, 5, 0)
                .single()
                .unwrap_or_default(),
        }
    }

    async fn mount_booking(api: &MockServer, user_id: Uuid) -> (Uuid, String) {
        let mut stay = crate::pages::bookings::test_booking("confirmed");
        stay.guest_id = user_id;
        let (id, code) = (stay.id, stay.confirmation_code.clone());
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/bookings/user/{user_id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(vec![stay]))
            .mount(api)
            .await;
        (id, code)
    }

    /// The thread under `/fr`: French chrome and timestamps, the host's text
    /// as entered (escaped), and a prefixed form.
    #[tokio::test]
    async fn the_thread_speaks_french_and_keeps_host_text() -> Result<(), Box<dyn std::error::Error>>
    {
        let (base, api) =
            serve_with(|router| router.page(super::messages_page).page(super::send_message))
                .await?;
        let user_id = sign_in(&api, Some("fr")).await;
        let (id, code) = mount_booking(&api, user_id).await;
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/bookings/{id}/messages")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(BookingMessagesWrapper {
                    messages: vec![host_message(id)],
                    unread_count: 0,
                }),
            )
            .mount(&api)
            .await;
        let page = no_redirects()?
            .get(format!("{base}/fr/bookings/{code}/messages"))
            .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
            .send()
            .await?
            .text()
            .await?;
        assert!(page.contains("Messages avec votre hôte"), "{page}");
        assert!(page.contains("5 déc. 2026"), "{page}");
        assert!(page.contains("14:05"), "{page}");
        assert!(
            page.contains("Bienvenue &lt;b&gt;chez nous&lt;/b&gt;"),
            "{page}"
        );
        assert!(
            page.contains(&format!(r#"action="/fr/bookings/{code}/messages""#)),
            "{page}"
        );

        Mock::given(method("POST"))
            .and(path(format!("/api/v1/bookings/{id}/messages")))
            .respond_with(ResponseTemplate::new(201).set_body_json(host_message(id)))
            .mount(&api)
            .await;
        let res = post_form(
            &no_redirects()?,
            format!("{base}/fr/bookings/{code}/messages"),
            &[("message_text", "Merci !")],
        )
        .header("cookie", format!("__Host-op_guest_session={SESSION_TOKEN}"))
        .send()
        .await?;
        assert_eq!(res.status(), reqwest::StatusCode::SEE_OTHER);
        assert_eq!(
            location(&res).as_deref(),
            Some(format!("/fr/bookings/{code}/messages").as_str())
        );
        Ok(())
    }
}
