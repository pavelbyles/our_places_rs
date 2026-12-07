//! Early-bird rule routes (#146): a listing manager lists, creates, edits,
//! pauses, resumes and deletes the listing's lead-time and booking-deadline
//! discounts.
//!
//! Every route goes through [`authz::require_listing_manager`], which reads the
//! live `listing.user_id`, so the owner and admins may manage a listing's rules
//! and nobody else may. Validation, the 20-rule limit and the listing lock are
//! in [`db_core::early_bird`]. "Today" is always the Jamaica date.

use crate::authz;
use actix_web::{HttpResponse, Responder, ResponseError, web};
use api_core::auth::Claims;
use api_core::error::ApiError;
use chrono::{NaiveDate, Utc};
use common::early_bird::{EarlyBirdRuleDto, EarlyBirdRuleInput, UpdateEarlyBirdRuleRequest};
use db_core::early_bird::{self as db_early_bird, EarlyBirdRuleRecord};
use db_core::error::DbError;
use sqlx::PgPool;
use uuid::Uuid;

/// The Jamaica date rules are checked against.
fn today() -> NaiveDate {
    common::reference::listing_today(Utc::now())
}

/// A rule as its listing's manager sees it, with its status on `today`.
fn dto(record: &EarlyBirdRuleRecord, today: NaiveDate) -> EarlyBirdRuleDto {
    EarlyBirdRuleDto::new(&record.rule, record.is_active, record.updated_at, today)
}

/// Turns a database error into the response, logging a refusal at `warn`
/// with who asked and about what. Server errors are logged at `error` when
/// the response is built.
fn refused(
    listing_id: Uuid,
    rule_id: Option<Uuid>,
    user_id: Uuid,
    action: &'static str,
) -> impl FnOnce(DbError) -> ApiError {
    move |e| {
        let err = ApiError::Database(e);
        if err.status_code().is_client_error() {
            tracing::warn!(
                %listing_id,
                rule_id = rule_id.map(tracing::field::display),
                %user_id,
                action,
                error = %err,
                "early-bird rule request refused"
            );
        }
        err
    }
}

/// Lists a listing's live early-bird rules, paused and expired ones included.
#[tracing::instrument(skip_all, fields(listing_id = %path))]
#[utoipa::path(
    get,
    path = "/api/v1/listings/{id}/early-bird-rules",
    tag = "early-bird",
    params(("id" = Uuid, Path, description = "Listing UUID")),
    responses(
        (status = 200, description = "The listing's rules, oldest first", body = [EarlyBirdRuleDto]),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Caller doesn't manage this listing"),
        (status = 404, description = "Listing not found"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn list_rules(
    claims: Claims,
    pool: web::Data<PgPool>,
    path: web::Path<Uuid>,
) -> Result<impl Responder, ApiError> {
    let listing_id = path.into_inner();
    authz::require_listing_manager(&pool, &claims, listing_id, "list_early_bird_rules").await?;
    let today = today();
    let rules = db_early_bird::list_for_listing(pool.get_ref(), listing_id, true)
        .await
        .map_err(refused(listing_id, None, claims.sub, "list"))?;
    let rules: Vec<EarlyBirdRuleDto> = rules.iter().map(|r| dto(r, today)).collect();
    Ok(HttpResponse::Ok().json(rules))
}

/// Adds an early-bird rule to a listing.
#[tracing::instrument(skip_all, fields(listing_id = %path))]
#[utoipa::path(
    post,
    path = "/api/v1/listings/{id}/early-bird-rules",
    tag = "early-bird",
    params(("id" = Uuid, Path, description = "Listing UUID")),
    request_body = EarlyBirdRuleInput,
    responses(
        (status = 201, description = "Rule created", body = EarlyBirdRuleDto),
        (status = 400, description = "An `EARLY_BIRD_*` validation code"),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Caller doesn't manage this listing"),
        (status = 404, description = "Listing not found"),
        (status = 422, description = "`EARLY_BIRD_RULE_LIMIT`: the listing already has 20 rules"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn create_rule(
    claims: Claims,
    pool: web::Data<PgPool>,
    path: web::Path<Uuid>,
    body: web::Json<EarlyBirdRuleInput>,
) -> Result<impl Responder, ApiError> {
    let listing_id = path.into_inner();
    authz::require_listing_manager(&pool, &claims, listing_id, "create_early_bird_rule").await?;
    let today = today();
    let record = db_early_bird::create(pool.get_ref(), listing_id, &body, today)
        .await
        .map_err(refused(listing_id, None, claims.sub, "create"))?;
    tracing::info!(
        %listing_id,
        rule_id = %record.rule.id,
        user_id = %claims.sub,
        kind = record.rule.kind.name(),
        percent = %record.rule.percent,
        "early-bird rule created"
    );
    Ok(HttpResponse::Created().json(dto(&record, today)))
}

/// Edits a rule's terms, pauses or resumes it, or both. The kind can't change;
/// every change, a resume included, is validated against today.
#[tracing::instrument(skip_all, fields(listing_id = %path.0, rule_id = %path.1))]
#[utoipa::path(
    patch,
    path = "/api/v1/listings/{id}/early-bird-rules/{rule_id}",
    tag = "early-bird",
    params(
        ("id" = Uuid, Path, description = "Listing UUID"),
        ("rule_id" = Uuid, Path, description = "Rule UUID")
    ),
    request_body = UpdateEarlyBirdRuleRequest,
    responses(
        (status = 200, description = "Rule updated", body = EarlyBirdRuleDto),
        (status = 400, description = "An `EARLY_BIRD_*` validation code, such as `EARLY_BIRD_KIND_IMMUTABLE` or `EARLY_BIRD_WINDOW_ENDED`"),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Caller doesn't manage this listing"),
        (status = 404, description = "Listing or rule not found"),
        (status = 422, description = "`VALIDATION_ERROR`: neither the terms nor `is_active` were sent"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn update_rule(
    claims: Claims,
    pool: web::Data<PgPool>,
    path: web::Path<(Uuid, Uuid)>,
    body: web::Json<UpdateEarlyBirdRuleRequest>,
) -> Result<impl Responder, ApiError> {
    let (listing_id, rule_id) = path.into_inner();
    authz::require_listing_manager(&pool, &claims, listing_id, "update_early_bird_rule").await?;
    let today = today();
    let log = || refused(listing_id, Some(rule_id), claims.sub, "update");
    let UpdateEarlyBirdRuleRequest { terms, is_active } = body.into_inner();
    let edited = match &terms {
        Some(terms) => Some(
            db_early_bird::update(pool.get_ref(), listing_id, rule_id, terms, today)
                .await
                .map_err(log())?,
        ),
        None => None,
    };
    let toggled = match is_active {
        Some(active) => Some(
            db_early_bird::set_active(pool.get_ref(), listing_id, rule_id, active, today)
                .await
                .map_err(log())?,
        ),
        None => None,
    };
    let record = toggled.or(edited).ok_or_else(|| {
        tracing::warn!(%listing_id, %rule_id, user_id = %claims.sub, "empty early-bird rule update");
        ApiError::Unprocessable {
            code: "VALIDATION_ERROR",
            message: "Send the rule's terms, is_active, or both.".to_string(),
        }
    })?;
    tracing::info!(
        %listing_id,
        %rule_id,
        user_id = %claims.sub,
        percent = %record.rule.percent,
        is_active = record.is_active,
        "early-bird rule updated"
    );
    Ok(HttpResponse::Ok().json(dto(&record, today)))
}

/// Deletes a rule. Bookings that used it keep their copy of its terms.
#[tracing::instrument(skip_all, fields(listing_id = %path.0, rule_id = %path.1))]
#[utoipa::path(
    delete,
    path = "/api/v1/listings/{id}/early-bird-rules/{rule_id}",
    tag = "early-bird",
    params(
        ("id" = Uuid, Path, description = "Listing UUID"),
        ("rule_id" = Uuid, Path, description = "Rule UUID")
    ),
    responses(
        (status = 204, description = "Rule deleted"),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Caller doesn't manage this listing"),
        (status = 404, description = "Listing or rule not found"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn delete_rule(
    claims: Claims,
    pool: web::Data<PgPool>,
    path: web::Path<(Uuid, Uuid)>,
) -> Result<impl Responder, ApiError> {
    let (listing_id, rule_id) = path.into_inner();
    authz::require_listing_manager(&pool, &claims, listing_id, "delete_early_bird_rule").await?;
    db_early_bird::soft_delete(pool.get_ref(), listing_id, rule_id)
        .await
        .map_err(refused(listing_id, Some(rule_id), claims.sub, "delete"))?;
    tracing::info!(%listing_id, %rule_id, user_id = %claims.sub, "early-bird rule deleted");
    Ok(HttpResponse::NoContent().finish())
}

/// Registers the rule routes under `/api/v1/listings`.
pub fn configure_listing_routes(cfg: &mut web::ServiceConfig) {
    cfg.route("/{id}/early-bird-rules", web::get().to(list_rules))
        .route("/{id}/early-bird-rules", web::post().to(create_rule))
        .route(
            "/{id}/early-bird-rules/{rule_id}",
            web::patch().to(update_rule),
        )
        .route(
            "/{id}/early-bird-rules/{rule_id}",
            web::delete().to(delete_rule),
        );
}
