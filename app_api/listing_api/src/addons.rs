//! Admin add-on catalogue and host listing add-on management routes (spec 104).
//!
//! Catalogue mutations require `UserRole::Admin`. Listing add-on reads return
//! active add-ons on active, non-deleted listings to public callers, and
//! optionally include inactive items for the listing owner or an admin.
//! Listing add-on writes require `require_listing_manager` and delegate
//! `listing -> listing_addon` locking, taxability inheritance, and price/unit
//! invariants to [`db_core::addon`].

use crate::authz;
use actix_web::{HttpResponse, Responder, web};
use api_core::auth::Claims;
use api_core::error::ApiError;
use common::addon::{
    AddonCatalogueDto, CreateAddonCatalogueRequest, CreateListingAddonRequest, ListingAddonDto,
    UpdateAddonCatalogueRequest, UpdateListingAddonRequest,
};
use db_core::addon as db_addon;
use db_core::error::DbError;
use serde::Deserialize;
use sqlx::PgPool;
use utoipa::IntoParams;
use uuid::Uuid;

/// Query parameters for listing the global add-on catalogue.
#[derive(Deserialize, IntoParams, Debug, Default)]
pub struct AddonCatalogueQuery {
    /// Include deactivated catalogue entries (admin callers only).
    #[serde(default)]
    pub include_inactive: Option<bool>,
}

/// Query parameters for listing a property's add-on services.
#[derive(Deserialize, IntoParams, Debug, Default)]
pub struct ListingAddonsQuery {
    /// Include inactive add-ons (honoured only for the listing owner or an admin).
    #[serde(default)]
    pub include_inactive: Option<bool>,
}

fn not_found() -> ApiError {
    ApiError::Database(DbError::Sqlx(sqlx::Error::RowNotFound))
}

/// Lists global add-on catalogue items for hosts and admins.
///
/// Hosts always receive active entries only; admins may pass
/// `?include_inactive=true` to view deactivated entries as well.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    get,
    path = "/api/v1/addon-catalogue",
    tag = "addons",
    params(AddonCatalogueQuery),
    responses(
        (status = 200, description = "Add-on catalogue entries", body = [AddonCatalogueDto]),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Caller is not a host or admin"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn list_addon_catalogue(
    claims: Claims,
    pool: web::Data<PgPool>,
    query: web::Query<AddonCatalogueQuery>,
) -> Result<impl Responder, ApiError> {
    let user =
        authz::require_host_or_admin(pool.get_ref(), &claims, "list_addon_catalogue").await?;
    let include_inactive = query.include_inactive.unwrap_or(false) && authz::is_admin(&user);
    let items = db_addon::list_addon_catalogue(pool.get_ref(), include_inactive).await?;
    Ok(HttpResponse::Ok().json(items))
}

/// Creates a new entry in the global add-on catalogue (admin only).
#[tracing::instrument(skip_all)]
#[utoipa::path(
    post,
    path = "/api/v1/admin/addon-catalogue",
    tag = "addons",
    request_body = CreateAddonCatalogueRequest,
    responses(
        (status = 201, description = "Catalogue entry created", body = AddonCatalogueDto),
        (status = 400, description = "Validation error or duplicate slug"),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Admin role required"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn create_addon_catalogue(
    claims: Claims,
    pool: web::Data<PgPool>,
    body: web::Json<CreateAddonCatalogueRequest>,
) -> Result<impl Responder, ApiError> {
    authz::require_admin(pool.get_ref(), &claims, "create_addon_catalogue").await?;
    let created = db_addon::create_addon_catalogue(pool.get_ref(), &body.into_inner()).await?;
    Ok(HttpResponse::Created().json(created))
}

/// Updates or soft-deactivates an existing add-on catalogue entry (admin only).
#[tracing::instrument(skip_all, fields(catalogue_id = %path))]
#[utoipa::path(
    patch,
    path = "/api/v1/admin/addon-catalogue/{id}",
    tag = "addons",
    params(("id" = Uuid, Path, description = "Catalogue entry UUID")),
    request_body = UpdateAddonCatalogueRequest,
    responses(
        (status = 200, description = "Catalogue entry updated", body = AddonCatalogueDto),
        (status = 400, description = "Validation error"),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Admin role required"),
        (status = 404, description = "Catalogue entry not found"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn update_addon_catalogue(
    claims: Claims,
    pool: web::Data<PgPool>,
    path: web::Path<Uuid>,
    body: web::Json<UpdateAddonCatalogueRequest>,
) -> Result<impl Responder, ApiError> {
    authz::require_admin(pool.get_ref(), &claims, "update_addon_catalogue").await?;
    let catalogue_id = path.into_inner();
    let updated =
        db_addon::update_addon_catalogue(pool.get_ref(), catalogue_id, &body.into_inner()).await?;
    Ok(HttpResponse::Ok().json(updated))
}

/// Lists add-on services configured for a listing.
///
/// Public callers receive active add-ons only for active, non-deleted listings
/// with an active owner (`404` otherwise). A verified listing manager (the
/// listing's owner or an admin) may inspect add-ons even while the listing is
/// inactive and may pass `?include_inactive=true` to include inactive add-ons.
#[tracing::instrument(skip_all, fields(listing_id = %path))]
#[utoipa::path(
    get,
    path = "/api/v1/listings/{id}/addons",
    tag = "addons",
    params(
        ("id" = Uuid, Path, description = "Listing UUID"),
        ListingAddonsQuery
    ),
    responses(
        (status = 200, description = "Listing add-ons", body = [ListingAddonDto]),
        (status = 404, description = "Listing not found, deleted, or inactive"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn list_listing_addons(
    claims: Option<Claims>,
    pool: web::Data<PgPool>,
    path: web::Path<Uuid>,
    query: web::Query<ListingAddonsQuery>,
) -> Result<impl Responder, ApiError> {
    let listing_id = path.into_inner();
    let row = sqlx::query!(
        r#"
        SELECT l.user_id, l.is_active, u.is_active AS owner_is_active, u.deleted_at AS owner_deleted_at
        FROM listing l
        INNER JOIN "user" u ON l.user_id = u.id
        WHERE l.id = $1 AND l.deleted_at IS NULL
        "#,
        listing_id
    )
    .fetch_optional(pool.get_ref())
    .await
    .map_err(|e| ApiError::Database(e.into()))?
    .ok_or_else(not_found)?;

    let is_manager = match claims.as_ref() {
        Some(c) => match authz::caller(pool.get_ref(), c).await {
            Ok(user) => authz::is_admin(&user) || user.id == row.user_id,
            Err(ApiError::Unauthorized(_)) => false,
            Err(e) => return Err(e),
        },
        None => false,
    };

    if !is_manager && (!row.is_active || !row.owner_is_active || row.owner_deleted_at.is_some()) {
        return Err(not_found());
    }

    let include_inactive = is_manager && query.include_inactive.unwrap_or(false);
    let addons =
        db_addon::list_listing_addons(pool.get_ref(), listing_id, include_inactive).await?;
    Ok(HttpResponse::Ok().json(addons))
}

/// Attaches a catalogue-backed or custom add-on service to a listing.
#[tracing::instrument(skip_all, fields(listing_id = %path))]
#[utoipa::path(
    post,
    path = "/api/v1/listings/{id}/addons",
    tag = "addons",
    params(("id" = Uuid, Path, description = "Listing UUID")),
    request_body = CreateListingAddonRequest,
    responses(
        (status = 201, description = "Listing add-on created", body = ListingAddonDto),
        (status = 400, description = "Validation error"),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Not the listing's owner or an admin"),
        (status = 404, description = "Listing not found"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn create_listing_addon(
    claims: Claims,
    pool: web::Data<PgPool>,
    path: web::Path<Uuid>,
    body: web::Json<CreateListingAddonRequest>,
) -> Result<impl Responder, ApiError> {
    let listing_id = path.into_inner();
    authz::require_listing_manager(pool.get_ref(), &claims, listing_id, "create_listing_addon")
        .await?;
    let created =
        db_addon::create_listing_addon(pool.get_ref(), listing_id, &body.into_inner()).await?;
    Ok(HttpResponse::Created().json(created))
}

/// Updates an existing listing add-on scoped strictly to `(listing_id, addon_id)`.
#[tracing::instrument(skip_all)]
#[utoipa::path(
    patch,
    path = "/api/v1/listings/{id}/addons/{addon_id}",
    tag = "addons",
    params(
        ("id" = Uuid, Path, description = "Listing UUID"),
        ("addon_id" = Uuid, Path, description = "Listing add-on UUID")
    ),
    request_body = UpdateListingAddonRequest,
    responses(
        (status = 200, description = "Listing add-on updated", body = ListingAddonDto),
        (status = 400, description = "Validation error"),
        (status = 401, description = "Missing or invalid user token"),
        (status = 403, description = "Not the listing's owner or an admin"),
        (status = 404, description = "Listing or add-on not found for this listing"),
        (status = 500, description = "Internal server error")
    )
)]
pub async fn update_listing_addon(
    claims: Claims,
    pool: web::Data<PgPool>,
    path: web::Path<(Uuid, Uuid)>,
    body: web::Json<UpdateListingAddonRequest>,
) -> Result<impl Responder, ApiError> {
    let (listing_id, addon_id) = path.into_inner();
    authz::require_listing_manager(pool.get_ref(), &claims, listing_id, "update_listing_addon")
        .await?;
    let updated =
        db_addon::update_listing_addon(pool.get_ref(), listing_id, addon_id, &body.into_inner())
            .await?;
    Ok(HttpResponse::Ok().json(updated))
}

/// Registers listing-scoped add-on routes under `/api/v1/listings`.
pub fn configure_listing_routes(cfg: &mut web::ServiceConfig) {
    cfg.route("/{id}/addons", web::get().to(list_listing_addons))
        .route("/{id}/addons", web::post().to(create_listing_addon))
        .route(
            "/{id}/addons/{addon_id}",
            web::patch().to(update_listing_addon),
        );
}

/// Registers global catalogue and admin add-on catalogue routes.
pub fn configure_routes(cfg: &mut web::ServiceConfig) {
    cfg.route(
        "/api/v1/addon-catalogue",
        web::get().to(list_addon_catalogue),
    )
    .route(
        "/api/v1/admin/addon-catalogue",
        web::post().to(create_addon_catalogue),
    )
    .route(
        "/api/v1/admin/addon-catalogue/{id}",
        web::patch().to(update_addon_catalogue),
    );
}
