//! Host/admin side of a booking's message thread.

use common::message_template::TemplateContext;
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
use web_client::{get_api_client, session::AdminSession};
use web_ui_common::components::chat::{chat_bubble, chat_thread};

use crate::pages::message_composer::{
    composer_templates, guest_profile_name, load_composer_templates, message_composer,
    template_date, thread_guest_name,
};
use crate::support::{host_or_admin, scoped_bookings, scoped_listings, service_token};

path_param!(code);

/// Message form fields.
#[derive(Deserialize)]
pub struct MessageForm {
    /// The message text.
    pub message_text: String,
}

/// Finds the booking by confirmation code (or ID) among the bookings the
/// user may manage, with its listing's name; anything else is a 404.
async fn managed_by_code(
    cx: &Cx,
    user: &AdminSession,
    code: &str,
) -> Result<(BookingResponse, Option<String>)> {
    let listings = scoped_listings(cx, user).await;
    let booking = scoped_bookings(cx, user, &listings)
        .await
        .into_iter()
        .find(|b| b.confirmation_code.eq_ignore_ascii_case(code) || b.id.to_string() == code)
        .ok_or_else(not_found)?;
    let listing_name = listings
        .into_iter()
        .find(|l| l.id == booking.listing_id)
        .map(|l| l.name);
    Ok((booking, listing_name))
}

#[component]
async fn message_bubble(cx: &Cx, message: BookingMessageResponse) -> Result<impl View> {
    let mine = message.sender_role != MessageSenderRole::Guest;
    let sent_at = message.created_at.format("%b %d, %H:%M").to_string();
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

/// The thread for one booking.
#[page("/admin/bookings/{code}/messages")]
pub async fn admin_messages_page(cx: &Cx) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let (booking, listing_name) = managed_by_code(cx, &user, code(cx)).await?;
    let token = service_token(cx, &user)?;
    let api = get_api_client(cx);
    let (thread, templates, profile_name) = tokio::join!(
        api.get_booking_messages_as(booking.id, &token),
        load_composer_templates(cx, &user, &token, booking.listing_id),
        guest_profile_name(cx, booking.guest_id),
    );
    let thread = thread.map_err(web_client::app_error)?;
    let ctx = TemplateContext {
        guest_name: profile_name.or_else(|| thread_guest_name(&thread.messages)),
        listing_name,
        check_in_date: Some(template_date(booking.date_from)),
        check_out_date: Some(template_date(booking.date_to)),
        confirmation_code: Some(booking.confirmation_code.clone()),
    };
    let templates = composer_templates(templates, &ctx, user.user_id);
    if thread.unread_count > 0
        && let Err(e) = api.mark_booking_messages_read_as(booking.id, &token).await
    {
        tracing::warn!("failed to mark messages read: {e}");
    }
    let action = format!("/admin/bookings/{}/messages", booking.confirmation_code);
    Ok(view! {
        <div class="mx-auto max-w-3xl space-y-6">
            <div>
                <a href="/admin/bookings" class="text-sm">"← Bookings"</a>
                <h1 class="text-2xl font-semibold">
                    (format!("Messages · {}", booking.confirmation_code))
                </h1>
            </div>
            chat_thread(
                attrs: topcoat::view::attributes! {
                    id="admin-messages-list"
                    class="rounded-xl border border-border p-4"
                },
                if thread.messages.is_empty() {
                    <p class="text-sm text-muted-foreground">"No messages yet."</p>
                }
                for message in thread.messages {
                    message_bubble(message: message)
                }
            )
            message_composer(action: action, templates: templates)
        </div>
    })
}

/// Sends a reply. HTMX gets the new bubble; a plain post returns to the thread.
#[page(POST "/admin/bookings/{code}/messages")]
pub async fn admin_send_message(
    cx: &Cx,
    /// The message form.
    Form(form): Form<MessageForm>,
) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let (booking, _) = managed_by_code(cx, &user, code(cx)).await?;
    let token = service_token(cx, &user)?;
    let text = form.message_text.trim().to_string();
    let sent = if text.is_empty() {
        Err("Write a message first.".to_string())
    } else {
        get_api_client(cx)
            .send_booking_message_as(booking.id, &text, &token)
            .await
            .map_err(|e| {
                tracing::info!("admin message rejected: {e}");
                "The message could not be sent.".to_string()
            })
    };
    if !topcoat::htmx::hx_request(cx) {
        return Err(see_other(format!(
            "/admin/bookings/{}/messages",
            booking.confirmation_code
        ))
        .into());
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
