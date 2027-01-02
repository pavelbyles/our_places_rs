//! HTTP handlers for per-host pre-arrival message templates (#134).

use actix_web::{HttpResponse, web};
use api_core::auth::Claims;
use api_core::error::ApiError;
use common::message_template::{
    CreateMessageTemplateRequest, MAX_TEMPLATES_PER_HOST, MessageTemplateResponse,
    UpdateMessageTemplateRequest, validate_template_fields,
};
use db_core::error::DbError;
use db_core::message_template as db_templates;
use serde::Deserialize;
use sqlx::PgPool;
use utoipa::IntoParams;
use uuid::Uuid;
use validator::Validate;

/// Optional query parameters for listing message templates.
#[derive(Debug, Deserialize, IntoParams)]
pub(super) struct ListMessageTemplatesQuery {
    /// Optional listing identifier used by admins to also include the listing host's templates.
    pub listing_id: Option<Uuid>,
}

/// Lists saved message templates for the authenticated host or admin.
///
/// When called by an admin with `?listing_id=<uuid>`, returns the admin's own templates
/// combined (and deduplicated) with the listing owner's templates. Non-admin callers
/// ignore `listing_id` and receive only their own templates.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    get,
    path = "/api/v1/message-templates",
    tag = "message-templates",
    params(ListMessageTemplatesQuery),
    responses(
        (status = 200, description = "Saved message templates", body = [MessageTemplateResponse]),
        (status = 400, description = "Invalid query parameter"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Listing not found")
    ),
    security(("bearer_auth" = []))
)]
pub(super) async fn list_message_templates(
    pool: web::Data<PgPool>,
    claims: Claims,
    query: web::Query<ListMessageTemplatesQuery>,
) -> Result<HttpResponse, ApiError> {
    let user =
        super::require_host_or_admin(pool.get_ref(), &claims, "list message templates").await?;

    let rows = if super::is_admin(&user)
        && let Some(listing_id) = query.listing_id
    {
        let host_id = sqlx::query_scalar!("SELECT user_id FROM listing WHERE id = $1", listing_id)
            .fetch_optional(pool.get_ref())
            .await
            .map_err(DbError::Sqlx)?
            .ok_or_else(super::not_found)?;

        db_templates::list_for_owners(pool.get_ref(), &[claims.sub, host_id])
            .await
            .map_err(ApiError::Database)?
    } else {
        db_templates::list_by_owner(pool.get_ref(), claims.sub)
            .await
            .map_err(ApiError::Database)?
    };

    let items: Vec<MessageTemplateResponse> = rows.into_iter().map(Into::into).collect();
    Ok(HttpResponse::Ok().json(items))
}

/// Creates a new pre-arrival message template owned by the authenticated host or admin.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/message-templates",
    tag = "message-templates",
    request_body = CreateMessageTemplateRequest,
    responses(
        (status = 201, description = "Message template created", body = MessageTemplateResponse),
        (status = 400, description = "Validation error or quota exceeded"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden")
    ),
    security(("bearer_auth" = []))
)]
pub(super) async fn create_message_template(
    pool: web::Data<PgPool>,
    claims: Claims,
    body: web::Json<CreateMessageTemplateRequest>,
) -> Result<HttpResponse, ApiError> {
    body.validate().map_err(ApiError::ValidationError)?;
    let payload = body.into_inner();
    let (title, tpl_body) = validate_template_fields(&payload.title, &payload.body)
        .map_err(|msg| ApiError::Database(DbError::ValidationError(msg)))?;

    let _user =
        super::require_host_or_admin(pool.get_ref(), &claims, "create message templates").await?;

    let current_count = db_templates::count_by_owner(pool.get_ref(), claims.sub)
        .await
        .map_err(ApiError::Database)?;
    if current_count >= MAX_TEMPLATES_PER_HOST {
        return Err(ApiError::Database(DbError::ValidationError(format!(
            "Maximum of {MAX_TEMPLATES_PER_HOST} message templates reached"
        ))));
    }

    let created = db_templates::create(
        pool.get_ref(),
        Uuid::new_v4(),
        claims.sub,
        &title,
        &tpl_body,
    )
    .await
    .map_err(ApiError::Database)?;
    Ok(HttpResponse::Created().json(MessageTemplateResponse::from(created)))
}

/// Updates an existing pre-arrival message template owned by the authenticated caller.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    put,
    path = "/api/v1/message-templates/{id}",
    tag = "message-templates",
    params(("id" = Uuid, Path, description = "Message template identifier")),
    request_body = UpdateMessageTemplateRequest,
    responses(
        (status = 200, description = "Message template updated", body = MessageTemplateResponse),
        (status = 400, description = "Validation error"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Template not found")
    ),
    security(("bearer_auth" = []))
)]
pub(super) async fn update_message_template(
    pool: web::Data<PgPool>,
    claims: Claims,
    id: web::Path<Uuid>,
    body: web::Json<UpdateMessageTemplateRequest>,
) -> Result<HttpResponse, ApiError> {
    body.validate().map_err(ApiError::ValidationError)?;
    let payload = body.into_inner();
    let (title, tpl_body) = validate_template_fields(&payload.title, &payload.body)
        .map_err(|msg| ApiError::Database(DbError::ValidationError(msg)))?;

    let _user =
        super::require_host_or_admin(pool.get_ref(), &claims, "update message templates").await?;

    let updated = db_templates::update(pool.get_ref(), *id, claims.sub, &title, &tpl_body)
        .await
        .map_err(ApiError::Database)?
        .ok_or_else(super::not_found)?;

    Ok(HttpResponse::Ok().json(MessageTemplateResponse::from(updated)))
}

/// Deletes an existing pre-arrival message template owned by the authenticated caller.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    delete,
    path = "/api/v1/message-templates/{id}",
    tag = "message-templates",
    params(("id" = Uuid, Path, description = "Message template identifier")),
    responses(
        (status = 204, description = "Message template deleted"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Template not found")
    ),
    security(("bearer_auth" = []))
)]
pub(super) async fn delete_message_template(
    pool: web::Data<PgPool>,
    claims: Claims,
    id: web::Path<Uuid>,
) -> Result<HttpResponse, ApiError> {
    let _user =
        super::require_host_or_admin(pool.get_ref(), &claims, "delete message templates").await?;

    let deleted = db_templates::delete(pool.get_ref(), *id, claims.sub)
        .await
        .map_err(ApiError::Database)?;

    if deleted {
        Ok(HttpResponse::NoContent().finish())
    } else {
        Err(super::not_found())
    }
}
