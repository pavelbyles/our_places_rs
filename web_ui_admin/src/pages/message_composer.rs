//! Shared reply composer for host/admin message threads (#134).
//!
//! Used by booking threads (`bookings/messages.rs`) and request/enquiry
//! threads (`requests.rs`). Templates are rendered server-side against the
//! thread's [`TemplateContext`] and carried in `data-template-body`; `ui.js`
//! copies the chosen body into the textarea without sending it.

use common::message_template::{
    MAX_TEMPLATE_BODY_LEN, MessageTemplateResponse, TemplateContext, render_template_body,
};
use common::models::{BookingMessageResponse, MessageSenderRole};
use topcoat::{
    Result,
    context::Cx,
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{
    get_api_client,
    session::{AdminRole, AdminSession},
};

use crate::pages::message_templates::PAGE as TEMPLATES_PAGE;

/// Element id of the composer textarea (the picker's target).
pub const TEXTAREA_ID: &str = "admin-message-text";
/// Element id of the live character counter.
const COUNTER_ID: &str = "admin-message-count";

/// A template ready for the picker: its body already has placeholders filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerTemplate {
    /// Template id (the option value).
    pub id: Uuid,
    /// Picker label.
    pub title: String,
    /// Body with placeholders resolved for this thread.
    pub body: String,
    /// Whether the signed-in user owns the template (vs. the listing's host).
    pub mine: bool,
}

/// Resolves each template against `ctx` and marks which ones `user_id` owns.
pub fn composer_templates(
    templates: Vec<MessageTemplateResponse>,
    ctx: &TemplateContext,
    user_id: Uuid,
) -> Vec<ComposerTemplate> {
    templates
        .into_iter()
        .map(|t| ComposerTemplate {
            id: t.id,
            body: render_template_body(&t.body, ctx),
            mine: t.owner_user_id == user_id,
            title: t.title,
        })
        .collect()
}

/// Loads the templates the composer can offer. Admins also get the listing
/// host's templates. A failure never blocks replying: it is logged and the
/// picker is simply empty.
pub async fn load_composer_templates(
    cx: &Cx,
    user: &AdminSession,
    token: &str,
    listing_id: Uuid,
) -> Vec<MessageTemplateResponse> {
    let scope = (user.role == AdminRole::Admin).then_some(listing_id);
    get_api_client(cx)
        .list_message_templates_as(token, scope)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, user_id = %user.user_id, %listing_id, "message templates unavailable; composer shows none");
            Vec::new()
        })
}

/// The guest's first name from their profile, for `{{guest_name}}`. Failure
/// is logged and yields `None`; combine with [`thread_guest_name`].
pub async fn guest_profile_name(cx: &Cx, guest_id: Uuid) -> Option<String> {
    get_api_client(cx)
        .get_user_profile(guest_id)
        .await
        .map_err(
            |e| tracing::warn!(error = %e, %guest_id, "guest profile unavailable for templates"),
        )
        .ok()
        .map(|u| u.first_name.trim().to_string())
        .filter(|n| !n.is_empty())
}

/// Fallback guest name: the sender name on the guest's latest thread message.
pub fn thread_guest_name(messages: &[BookingMessageResponse]) -> Option<String> {
    messages
        .iter()
        .rev()
        .find(|m| m.sender_role == MessageSenderRole::Guest)
        .map(|m| m.sender_name.trim().to_string())
        .filter(|n| !n.is_empty())
}

/// Trims a reply and checks it is non-empty and at most
/// [`MAX_TEMPLATE_BODY_LEN`] characters. A resolved template can exceed the
/// textarea's `maxlength` (script-set values bypass it), so the server checks
/// too; the error is shown inline and `ui.js` keeps the draft.
pub fn check_reply(text: &str) -> std::result::Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        Err("Write a message first.".to_string())
    } else if text.chars().count() > MAX_TEMPLATE_BODY_LEN {
        Err(format!(
            "Messages can be at most {MAX_TEMPLATE_BODY_LEN} characters. Shorten it and send again."
        ))
    } else {
        Ok(text.to_string())
    }
}

/// Formats a stay date the way template placeholders show it.
pub fn template_date(date: chrono::NaiveDate) -> String {
    date.format("%a %-d %b %Y").to_string()
}

#[component]
async fn template_option(cx: &Cx, template: ComposerTemplate) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        <option value=(template.id.to_string()) data-template-body=(template.body)>
            (template.title)
        </option>
    })
}

#[component]
async fn template_picker(cx: &Cx, templates: Vec<ComposerTemplate>) -> Result<impl View> {
    let _ = cx;
    let grouped = templates.iter().any(|t| !t.mine);
    let (mine, host): (Vec<_>, Vec<_>) = templates.into_iter().partition(|t| t.mine);
    Ok(view! {
        <label for="template-picker" class="sr-only">"Insert a template"</label>
        <select
            id="template-picker"
            data-template-picker=(TEXTAREA_ID)
            class="h-9 rounded-lg border border-border bg-card px-2 text-sm"
        >
            <option value="">"Insert a template…"</option>
            if grouped {
                if !mine.is_empty() {
                    <optgroup label="My templates">
                        for t in mine {
                            template_option(template: t)
                        }
                    </optgroup>
                }
                <optgroup label="Host templates">
                    for t in host {
                        template_option(template: t)
                    }
                </optgroup>
            } else {
                for t in mine {
                    template_option(template: t)
                }
            }
        </select>
    })
}

/// Multi-line reply form with the template picker. HTMX appends the sent
/// bubble to `#admin-messages-list`; a validation alert keeps the draft.
#[component]
pub async fn message_composer(
    cx: &Cx,
    /// Form action (also the `hx-post` target).
    action: String,
    /// Templates offered in the picker.
    templates: Vec<ComposerTemplate>,
) -> Result<impl View> {
    let _ = cx;
    let max = MAX_TEMPLATE_BODY_LEN.to_string();
    Ok(view! {
        <form
            id="admin-message-form"
            method="post"
            action=(action.clone())
            hx-post=(action)
            hx-target="#admin-messages-list"
            hx-swap="beforeend"
            data-reset-on-success=""
            class="space-y-2"
        >
            <div class="flex flex-wrap items-center gap-2 text-sm">
                if templates.is_empty() {
                    <p id="templates-empty-hint" class="text-muted-foreground">
                        "No templates yet — "
                        <a href=(TEMPLATES_PAGE) class="underline">"Create one"</a>
                    </p>
                } else {
                    template_picker(templates: templates)
                    <a href=(TEMPLATES_PAGE) class="underline">"Manage templates"</a>
                }
            </div>
            <label for=(TEXTAREA_ID) class="sr-only">"Message"</label>
            <textarea
                id=(TEXTAREA_ID)
                name="message_text"
                rows="4"
                required=(true)
                maxlength=(max.clone())
                data-submit-on-mod-enter=""
                data-char-count-target=(COUNTER_ID)
                data-char-max=(max.clone())
                placeholder="Reply to the guest…"
                class="w-full rounded-lg border border-border bg-card p-3 text-sm"
            ></textarea>
            <div class="flex items-center justify-between gap-2">
                <span id=(COUNTER_ID) aria-live="polite" class="text-xs text-muted-foreground">
                    (format!("0 / {max}"))
                </span>
                <button
                    type="submit"
                    class="h-10 rounded-lg bg-primary px-5 text-sm font-medium text-primary-foreground"
                >
                    "Send"
                </button>
            </div>
        </form>
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn tpl(owner: Uuid, title: &str, body: &str) -> MessageTemplateResponse {
        let now = Utc::now();
        MessageTemplateResponse {
            id: Uuid::now_v7(),
            owner_user_id: owner,
            title: title.into(),
            body: body.into(),
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn composer_templates_resolve_placeholders_and_ownership() {
        let me = Uuid::now_v7();
        let host = Uuid::now_v7();
        let ctx = TemplateContext {
            guest_name: Some("Ana".into()),
            listing_name: Some("Coral Villa".into()),
            check_in_date: None,
            check_out_date: None,
            confirmation_code: None,
        };
        let out = composer_templates(
            vec![
                tpl(
                    me,
                    "Mine",
                    "Hi {{guest_name}} at {{listing_name}}{{confirmation_code}}!",
                ),
                tpl(host, "Theirs", "x"),
            ],
            &ctx,
            me,
        );
        assert_eq!(out[0].body, "Hi Ana at Coral Villa!");
        assert!(check_reply("  ").is_err());
        assert_eq!(check_reply(" hi\n").as_deref(), Ok("hi"));
        assert!(check_reply(&"é".repeat(MAX_TEMPLATE_BODY_LEN)).is_ok());
        assert!(check_reply(&"é".repeat(MAX_TEMPLATE_BODY_LEN + 1)).is_err());
        assert!(out[0].mine);
        assert!(!out[1].mine);
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use topcoat::view::ViewExt;

    async fn render(templates: Vec<ComposerTemplate>) -> String {
        let cx = &Cx::default();
        let view = view! {
            message_composer(action: "/admin/requests/1/messages".into(), templates: templates)
        };
        match view.first().await {
            Ok(h) => h.render(cx),
            Err(e) => panic!("render failed: {e}"),
        }
    }

    fn ct(title: &str, body: &str, mine: bool) -> ComposerTemplate {
        ComposerTemplate {
            id: Uuid::now_v7(),
            title: title.into(),
            body: body.into(),
            mine,
        }
    }

    #[tokio::test]
    async fn empty_state_links_to_create_and_keeps_textarea() {
        let out = render(Vec::new()).await;
        assert!(out.contains("No templates yet — "), "{out}");
        assert!(out.contains(r#"href="/admin/message-templates""#), "{out}");
        assert!(!out.contains("data-template-picker"), "{out}");
        assert!(
            out.contains(r#"<textarea id="admin-message-text" name="message_text""#),
            "{out}"
        );
        assert!(out.contains(r#"maxlength="2000""#), "{out}");
        assert!(out.contains("data-submit-on-mod-enter"), "{out}");
        assert!(out.contains("data-reset-on-success"), "{out}");
    }

    #[tokio::test]
    async fn host_sees_flat_picker_with_escaped_bodies() {
        let out = render(vec![ct("Gate", "Code <b>\"1&2\"</b>\nWi-Fi", true)]).await;
        assert!(
            out.contains(r#"data-template-picker="admin-message-text""#),
            "{out}"
        );
        assert!(out.contains("Manage templates"), "{out}");
        assert!(!out.contains("<optgroup"), "{out}");
        // Inside a quoted attribute only `"` and `&` can break out; `<` is inert.
        assert!(
            out.contains(r#"data-template-body="Code <b>&quot;1&amp;2&quot;</b>"#),
            "{out}"
        );
        assert!(
            !out.contains(r#""1&2""#),
            "attribute must escape quotes/amps: {out}"
        );
        assert!(out.contains("data-template-body="), "{out}");
    }

    #[tokio::test]
    async fn admin_with_host_templates_sees_optgroups() {
        let out = render(vec![ct("Mine", "a", true), ct("Host's", "b", false)]).await;
        let mine = out.find(r#"<optgroup label="My templates">"#);
        let host = out.find(r#"<optgroup label="Host templates">"#);
        assert!(mine.is_some() && host.is_some() && mine < host, "{out}");
    }

    #[test]
    fn thread_guest_name_uses_latest_guest_message() {
        let msg = |name: &str, role| BookingMessageResponse {
            id: Uuid::now_v7(),
            conversation_id: None,
            booking_id: None,
            enquiry_id: None,
            request_id: None,
            sender_id: Uuid::nil(),
            sender_name: name.into(),
            sender_role: role,
            message_text: "hi".into(),
            created_at: chrono::Utc::now(),
            read_at: None,
        };
        assert_eq!(thread_guest_name(&[]), None);
        let msgs = [
            msg("Ana B", MessageSenderRole::Guest),
            msg("Host", MessageSenderRole::Host),
        ];
        assert_eq!(thread_guest_name(&msgs).as_deref(), Some("Ana B"));
    }
}
