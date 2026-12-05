//! Per-host pre-arrival message templates (`/admin/message-templates`, #134).
//!
//! Hosts and admins manage their own reusable templates here; the message
//! composers on booking, request and enquiry threads offer them for pre-fill.
//! Dispatch-only staff get `403`. Template bodies are never logged: they may
//! hold gate codes or Wi-Fi passwords.

use common::message_template::{
    CreateMessageTemplateRequest, MAX_TEMPLATE_BODY_LEN, MAX_TEMPLATE_TITLE_LEN,
    MessageTemplateResponse, UpdateMessageTemplateRequest, validate_template_fields,
};
use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{forbidden, not_found, see_other},
        page, parse_query_params, path_param,
    },
    view::{View, component, view},
};
use uuid::Uuid;
use web_client::{client::UserCallError, get_api_client};

use crate::support::{host_or_admin, service_token};

path_param!(id);

/// Route path for the message templates page.
pub const PAGE: &str = "/admin/message-templates";

/// Placeholders the composer resolves when a template is inserted.
pub const PLACEHOLDERS: [(&str, &str); 5] = [
    ("{{guest_name}}", "Guest's name"),
    ("{{listing_name}}", "Property name"),
    ("{{check_in_date}}", "Check-in date"),
    ("{{check_out_date}}", "Check-out date"),
    ("{{confirmation_code}}", "Booking confirmation code"),
];

#[derive(Deserialize, Default)]
struct NoticeQuery {
    #[serde(default)]
    notice: Option<String>,
}

fn notice_text(code: &str) -> Option<&'static str> {
    match code {
        "created" => Some("Template saved."),
        "updated" => Some("Template updated."),
        "deleted" => Some("Template deleted."),
        _ => None,
    }
}

/// Form payload for creating or editing a template.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct TemplateForm {
    /// Short label shown in the composer's template picker.
    #[serde(default)]
    pub title: String,
    /// Template body, which may contain placeholders.
    #[serde(default)]
    pub body: String,
}

fn describe_error(err: &UserCallError) -> String {
    match err {
        UserCallError::Api(r) => r.message.clone(),
        UserCallError::NotFound => "That template no longer exists.".into(),
        other => {
            tracing::warn!(error = %other, "message template request failed");
            "The template could not be saved. Try again shortly.".into()
        }
    }
}

async fn load_templates(
    cx: &Cx,
    token: &str,
) -> Result<(Vec<MessageTemplateResponse>, Option<String>)> {
    match get_api_client(cx)
        .list_message_templates_as(token, None)
        .await
    {
        Ok(items) => Ok((items, None)),
        Err(UserCallError::Unauthorized) => Err(forbidden().into()),
        Err(e) => {
            tracing::warn!(error = %e, "failed to load message templates");
            Ok((
                Vec::new(),
                Some("Templates could not be loaded. Try again shortly.".into()),
            ))
        }
    }
}

#[component]
async fn placeholder_reference(cx: &Cx) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        <section
            id="template-placeholders"
            aria-labelledby="template-placeholders-title"
            class="rounded-xl border border-border bg-card p-4 space-y-2"
        >
            <h2 id="template-placeholders-title" class="text-sm font-semibold">
                "Placeholders"
            </h2>
            <p class="text-xs text-muted-foreground">
                "These are filled in from the booking when you insert a template. You can still edit the text before sending."
            </p>
            <ul class="grid gap-1 text-sm sm:grid-cols-2">
                for (token, label) in PLACEHOLDERS {
                    <li>
                        <code class="rounded bg-muted px-1">(token)</code>
                        " — "
                        (label)
                    </li>
                }
            </ul>
        </section>
    })
}

#[component]
async fn template_row(cx: &Cx, template: MessageTemplateResponse) -> Result<impl View> {
    let _ = cx;
    let update_action = format!("{PAGE}/{}", template.id);
    let delete_action = format!("{PAGE}/{}/delete", template.id);
    let title_id = format!("template-title-{}", template.id);
    let body_id = format!("template-body-{}", template.id);
    Ok(view! {
        <li
            id=(format!("template-{}", template.id))
            class="rounded-xl border border-border bg-card p-4 space-y-3"
        >
            <details>
                <summary class="cursor-pointer font-medium">(template.title.clone())</summary>
                <form method="post" action=(update_action) class="mt-3 space-y-2">
                    <label for=(title_id.clone()) class="block text-xs font-medium">"Title"</label>
                    <input
                        id=(title_id)
                        name="title"
                        required=(true)
                        maxlength=(MAX_TEMPLATE_TITLE_LEN.to_string())
                        value=(template.title.clone())
                        class="h-10 w-full rounded-lg border border-border bg-card px-3 text-sm"
                    />
                    <label for=(body_id.clone()) class="block text-xs font-medium">"Message"</label>
                    <textarea
                        id=(body_id)
                        name="body"
                        rows="6"
                        required=(true)
                        maxlength=(MAX_TEMPLATE_BODY_LEN.to_string())
                        class="w-full rounded-lg border border-border bg-card p-3 text-sm"
                    >
                        (template.body.clone())
                    </textarea>
                    <button
                        type="submit"
                        class="h-10 rounded-lg bg-primary px-5 text-sm font-medium text-primary-foreground"
                    >
                        "Save changes"
                    </button>
                </form>
            </details>
            <form method="post" action=(delete_action)>
                <button type="submit" class="text-sm text-destructive">"Delete"</button>
            </form>
        </li>
    })
}

#[component]
async fn message_templates_view(
    cx: &Cx,
    templates: Vec<MessageTemplateResponse>,
    notice: Option<String>,
    error: Option<String>,
    form: TemplateForm,
) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        <div class="mx-auto max-w-3xl space-y-6">
            <div>
                <h1 class="text-2xl font-semibold">"Message templates"</h1>
                <p class="text-sm text-muted-foreground">
                    "Save pre-arrival messages (check-in steps, gate codes, directions, Wi-Fi) and insert them when replying to guests."
                </p>
            </div>
            if let Some(notice) = notice {
                <p id="template-notice" role="status" class="text-sm">(notice)</p>
            }
            if let Some(error) = error {
                <p id="template-error" role="alert" class="text-sm text-destructive">(error)</p>
            }
            placeholder_reference()
            <section aria-labelledby="templates-title" class="space-y-3">
                <h2 id="templates-title" class="text-lg font-semibold">"Your templates"</h2>
                if templates.is_empty() {
                    <p id="templates-empty" class="text-sm text-muted-foreground">
                        "No templates yet. Create your first one below."
                    </p>
                } else {
                    <ul id="templates-list" class="space-y-3">
                        for template in templates {
                            template_row(template: template)
                        }
                    </ul>
                }
            </section>
            <section aria-labelledby="new-template-title" class="space-y-2">
                <h2 id="new-template-title" class="text-lg font-semibold">"New template"</h2>
                <form id="new-template-form" method="post" action=(PAGE) class="space-y-2">
                    <label for="new-template-title-input" class="block text-xs font-medium">
                        "Title"
                    </label>
                    <input
                        id="new-template-title-input"
                        name="title"
                        required=(true)
                        maxlength=(MAX_TEMPLATE_TITLE_LEN.to_string())
                        value=(form.title)
                        placeholder="Check-in instructions"
                        class="h-10 w-full rounded-lg border border-border bg-card px-3 text-sm"
                    />
                    <label for="new-template-body-input" class="block text-xs font-medium">
                        "Message"
                    </label>
                    <textarea
                        id="new-template-body-input"
                        name="body"
                        rows="6"
                        required=(true)
                        maxlength=(MAX_TEMPLATE_BODY_LEN.to_string())
                        placeholder="Hi {{guest_name}}, welcome to {{listing_name}}!"
                        class="w-full rounded-lg border border-border bg-card p-3 text-sm"
                    >
                        (form.body)
                    </textarea>
                    <button
                        type="submit"
                        class="h-10 rounded-lg bg-primary px-5 text-sm font-medium text-primary-foreground"
                    >
                        "Save template"
                    </button>
                </form>
            </section>
        </div>
    })
}

/// Lists the signed-in host's or admin's templates with create, edit and delete forms.
#[page("/admin/message-templates")]
pub async fn message_templates_page(cx: &Cx) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let token = service_token(cx, &user)?;
    let notice = parse_query_params::<NoticeQuery>(cx)
        .unwrap_or_default()
        .notice
        .as_deref()
        .and_then(notice_text)
        .map(str::to_string);
    let (templates, error) = load_templates(cx, &token).await?;
    Ok(view! {
        message_templates_view(
            templates: templates,
            notice: notice,
            error: error,
            form: TemplateForm::default()
        )
    })
}

/// Creates a template owned by the signed-in user.
#[page(POST "/admin/message-templates")]
pub async fn create_message_template_submit(
    cx: &Cx,
    /// Submitted form values.
    Form(form): Form<TemplateForm>,
) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let token = service_token(cx, &user)?;
    let error = match validate_template_fields(&form.title, &form.body) {
        Err(msg) => msg,
        Ok((title, body)) => {
            let req = CreateMessageTemplateRequest { title, body };
            match get_api_client(cx)
                .create_message_template_as(&req, &token)
                .await
            {
                Ok(created) => {
                    tracing::info!(template_id = %created.id, user_id = %user.user_id, "message template created");
                    return Err(see_other(format!("{PAGE}?notice=created")).into());
                }
                Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
                Err(e) => describe_error(&e),
            }
        }
    };
    let (templates, load_error) = load_templates(cx, &token).await?;
    Ok(view! {
        message_templates_view(
            templates: templates,
            notice: None,
            error: Some(load_error.map_or(error.clone(), |l| format!("{error} {l}"))),
            form: form
        )
    })
}

/// Updates one of the signed-in user's templates.
#[page(POST "/admin/message-templates/{id}")]
pub async fn update_message_template_submit(
    cx: &Cx,
    /// Submitted form values.
    Form(form): Form<TemplateForm>,
) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let template_id = Uuid::parse_str(id(cx)).map_err(|_| not_found())?;
    let token = service_token(cx, &user)?;
    let error = match validate_template_fields(&form.title, &form.body) {
        Err(msg) => msg,
        Ok((title, body)) => {
            let req = UpdateMessageTemplateRequest { title, body };
            match get_api_client(cx)
                .update_message_template_as(template_id, &req, &token)
                .await
            {
                Ok(_) => {
                    tracing::info!(template_id = %template_id, user_id = %user.user_id, "message template updated");
                    return Err(see_other(format!("{PAGE}?notice=updated")).into());
                }
                Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
                Err(e) => describe_error(&e),
            }
        }
    };
    let (templates, _) = load_templates(cx, &token).await?;
    Ok(view! {
        message_templates_view(
            templates: templates,
            notice: None,
            error: Some(error),
            form: TemplateForm::default()
        )
    })
}

/// Deletes one of the signed-in user's templates.
#[page(POST "/admin/message-templates/{id}/delete")]
pub async fn delete_message_template_submit(cx: &Cx) -> Result<impl View> {
    let user = host_or_admin(cx).await?;
    let template_id = Uuid::parse_str(id(cx)).map_err(|_| not_found())?;
    let token = service_token(cx, &user)?;
    let error = match get_api_client(cx)
        .delete_message_template_as(template_id, &token)
        .await
    {
        Ok(()) => {
            tracing::info!(template_id = %template_id, user_id = %user.user_id, "message template deleted");
            return Err(see_other(format!("{PAGE}?notice=deleted")).into());
        }
        Err(UserCallError::Unauthorized) => return Err(forbidden().into()),
        Err(e) => describe_error(&e),
    };
    let (templates, _) = load_templates(cx, &token).await?;
    Ok(view! {
        message_templates_view(
            templates: templates,
            notice: None,
            error: Some(error),
            form: TemplateForm::default()
        )
    })
}
