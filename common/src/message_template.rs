//! Per-host pre-arrival message template DTOs, validation, and single-pass placeholder renderer.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use validator::{Validate, ValidationError};

/// Maximum number of saved message templates allowed per host or admin user.
pub const MAX_TEMPLATES_PER_HOST: i64 = 50;

/// Maximum character count for a message template title (after trimming).
pub const MAX_TEMPLATE_TITLE_LEN: usize = 100;

/// Maximum character count for a message template body (after trimming).
pub const MAX_TEMPLATE_BODY_LEN: usize = 2000;

/// A saved pre-arrival message template returned by the API.
#[derive(Debug, Serialize, Deserialize, ToSchema, Clone, PartialEq, Eq)]
pub struct MessageTemplateResponse {
    /// Unique template identifier.
    pub id: Uuid,
    /// User identifier of the host or admin who owns this template.
    pub owner_user_id: Uuid,
    /// Short display label shown in the template selector.
    pub title: String,
    /// Template body, which may contain `{{placeholder}}` tokens.
    pub body: String,
    /// Creation timestamp (UTC).
    pub created_at: DateTime<Utc>,
    /// Last modification timestamp (UTC).
    pub updated_at: DateTime<Utc>,
}

/// Request payload to create a new pre-arrival message template.
#[derive(Debug, Serialize, Deserialize, ToSchema, Validate, Clone, PartialEq, Eq)]
pub struct CreateMessageTemplateRequest {
    /// Short display title (1..=100 chars trimmed, single-line, no control characters).
    #[validate(custom(function = "validate_title_field"))]
    pub title: String,
    /// Template message body (1..=2000 chars trimmed, no control characters except `\n`, `\r`, `\t`).
    #[validate(custom(function = "validate_body_field"))]
    pub body: String,
}

/// Request payload to update an existing pre-arrival message template.
#[derive(Debug, Serialize, Deserialize, ToSchema, Validate, Clone, PartialEq, Eq)]
pub struct UpdateMessageTemplateRequest {
    /// Updated display title (1..=100 chars trimmed, single-line, no control characters).
    #[validate(custom(function = "validate_title_field"))]
    pub title: String,
    /// Updated template body (1..=2000 chars trimmed, no control characters except `\n`, `\r`, `\t`).
    #[validate(custom(function = "validate_body_field"))]
    pub body: String,
}

/// Stay and guest context used to resolve placeholders when pre-filling a message template.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TemplateContext {
    /// Guest display name (or `None` if unavailable).
    pub guest_name: Option<String>,
    /// Property listing name (or `None` if unavailable).
    pub listing_name: Option<String>,
    /// Formatted check-in date (or `None` for open enquiries without dates).
    pub check_in_date: Option<String>,
    /// Formatted check-out date (or `None` for open enquiries without dates).
    pub check_out_date: Option<String>,
    /// Booking confirmation code (or `None` for requests/enquiries).
    pub confirmation_code: Option<String>,
}

fn validate_title_str(title: &str) -> Result<String, String> {
    if title.chars().any(char::is_control) {
        return Err("Template title cannot contain control characters or newlines".to_string());
    }
    let trimmed = title.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > MAX_TEMPLATE_TITLE_LEN {
        return Err(format!(
            "Template title must be between 1 and {MAX_TEMPLATE_TITLE_LEN} characters"
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_body_str(body: &str) -> Result<String, String> {
    if body
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
    {
        return Err("Template body contains invalid control characters".to_string());
    }
    let trimmed = body.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > MAX_TEMPLATE_BODY_LEN {
        return Err(format!(
            "Template body must be between 1 and {MAX_TEMPLATE_BODY_LEN} characters"
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_title_field(title: &str) -> Result<(), ValidationError> {
    validate_title_str(title).map(|_| ()).map_err(|msg| {
        let mut err = ValidationError::new("invalid_template_title");
        err.message = Some(std::borrow::Cow::Owned(msg));
        err
    })
}

fn validate_body_field(body: &str) -> Result<(), ValidationError> {
    validate_body_str(body).map(|_| ()).map_err(|msg| {
        let mut err = ValidationError::new("invalid_template_body");
        err.message = Some(std::borrow::Cow::Owned(msg));
        err
    })
}

/// Validates and trims `title` and `body`, returning `(trimmed_title, trimmed_body)` or a user-facing error.
pub fn validate_template_fields(title: &str, body: &str) -> Result<(String, String), String> {
    let clean_title = validate_title_str(title)?;
    let clean_body = validate_body_str(body)?;
    Ok((clean_title, clean_body))
}

/// Resolves known `{{...}}` placeholders in `template_body` using a single-pass scanner.
///
/// Supported tokens: `{{guest_name}}`, `{{listing_name}}`, `{{check_in_date}}`,
/// `{{check_out_date}}`, and `{{confirmation_code}}`. Missing (`None`) fields resolve to `""`
/// without altering surrounding whitespace. Unrecognized tokens are emitted literally, and
/// substituted values are never re-scanned (preventing second-order expansion).
pub fn render_template_body(template_body: &str, ctx: &TemplateContext) -> String {
    let mut out = String::with_capacity(template_body.len());
    let mut rest = template_body;

    while let Some(open_idx) = rest.find("{{") {
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + 2..];
        if let Some(close_idx) = after_open.find("}}") {
            let token = &after_open[..close_idx];
            match token {
                "guest_name" => out.push_str(ctx.guest_name.as_deref().unwrap_or("")),
                "listing_name" => out.push_str(ctx.listing_name.as_deref().unwrap_or("")),
                "check_in_date" => out.push_str(ctx.check_in_date.as_deref().unwrap_or("")),
                "check_out_date" => out.push_str(ctx.check_out_date.as_deref().unwrap_or("")),
                "confirmation_code" => {
                    out.push_str(ctx.confirmation_code.as_deref().unwrap_or(""));
                }
                _ => {
                    out.push_str("{{");
                    out.push_str(token);
                    out.push_str("}}");
                }
            }
            rest = &after_open[close_idx + 2..];
        } else {
            out.push_str("{{");
            rest = after_open;
        }
    }

    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_request_and_trimmed_fields() -> Result<(), Box<dyn std::error::Error>> {
        let req = CreateMessageTemplateRequest {
            title: "  Check-in info  ".to_string(),
            body: "  Welcome!\nGate code: 1234\tSee you soon.  ".to_string(),
        };
        req.validate()?;
        let (title, body) = validate_template_fields(&req.title, &req.body)?;
        assert_eq!(title, "Check-in info");
        assert_eq!(body, "Welcome!\nGate code: 1234\tSee you soon.");
        Ok(())
    }

    #[test]
    fn boundary_lengths_and_multibyte_utf8() -> Result<(), Box<dyn std::error::Error>> {
        let title_100 = "é".repeat(100);
        let body_2000 = "🌴".repeat(2000);
        let req = UpdateMessageTemplateRequest {
            title: title_100.clone(),
            body: body_2000.clone(),
        };
        req.validate()?;
        let (t, b) = validate_template_fields(&title_100, &body_2000)?;
        assert_eq!(t.chars().count(), 100);
        assert_eq!(b.chars().count(), 2000);

        let title_101 = "é".repeat(101);
        assert!(validate_template_fields(&title_101, "ok").is_err());

        let body_2001 = "a".repeat(2001);
        assert!(validate_template_fields("ok", &body_2001).is_err());
        Ok(())
    }

    #[test]
    fn rejects_empty_whitespace_and_control_characters() {
        assert!(validate_template_fields("   ", "Valid body").is_err());
        assert!(validate_template_fields("Valid title", "  \n\t  ").is_err());
        assert!(validate_template_fields("Line\nbreak", "Valid body").is_err());
        assert!(validate_template_fields("Carriage\rreturn", "Valid body").is_err());
        assert!(validate_template_fields("Tab\tchar", "Valid body").is_err());
        assert!(validate_template_fields("Null\0char", "Valid body").is_err());
        assert!(validate_template_fields("Valid", "Null\0byte").is_err());

        let invalid_req = CreateMessageTemplateRequest {
            title: "   ".to_string(),
            body: "\0".to_string(),
        };
        assert!(invalid_req.validate().is_err());
    }

    #[test]
    fn render_template_body_substitutes_all_tokens_and_preserves_formatting() {
        let tpl = "Hi {{guest_name}},\n\nWelcome to {{listing_name}}!\n  Check-in: {{check_in_date}}\n  Check-out: {{check_out_date}}\nRef: {{confirmation_code}}";
        let ctx = TemplateContext {
            guest_name: Some("Maya".to_string()),
            listing_name: Some("Villa Coral".to_string()),
            check_in_date: Some("Dec 15, 2026".to_string()),
            check_out_date: Some("Dec 20, 2026".to_string()),
            confirmation_code: Some("OP-9912".to_string()),
        };
        let rendered = render_template_body(tpl, &ctx);
        assert_eq!(
            rendered,
            "Hi Maya,\n\nWelcome to Villa Coral!\n  Check-in: Dec 15, 2026\n  Check-out: Dec 20, 2026\nRef: OP-9912"
        );
    }

    #[test]
    fn render_template_body_handles_none_unknown_and_unclosed_tokens() {
        let tpl = "Hi {{guest_name}}, ref={{confirmation_code}}, keep={{unknown_var}} & {{unclosed";
        let ctx = TemplateContext {
            guest_name: Some("Alex".to_string()),
            listing_name: None,
            check_in_date: None,
            check_out_date: None,
            confirmation_code: None,
        };
        assert_eq!(
            render_template_body(tpl, &ctx),
            "Hi Alex, ref=, keep={{unknown_var}} & {{unclosed"
        );
    }

    #[test]
    fn render_template_body_prevents_second_order_expansion_and_preserves_html() {
        let tpl = "Guest: {{guest_name}} | Code: {{confirmation_code}} | Listing: {{listing_name}}";
        let ctx = TemplateContext {
            guest_name: Some("{{confirmation_code}}".to_string()),
            listing_name: Some("<script>alert(1)</script>".to_string()),
            check_in_date: None,
            check_out_date: None,
            confirmation_code: Some("SECRET-42".to_string()),
        };
        assert_eq!(
            render_template_body(tpl, &ctx),
            "Guest: {{confirmation_code}} | Code: SECRET-42 | Listing: <script>alert(1)</script>"
        );
    }
}
