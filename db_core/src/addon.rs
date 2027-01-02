//! Add-on catalogue, listing add-on, and booking add-on repository.
//!
//! Enforces catalogue taxability inheritance, `listing_id` scoping on all
//! listing add-on reads and updates, deterministic `listing -> listing_addon`
//! row locking, the per-listing active add-on cap, and single-query batch
//! loading of immutable `booking_addon` snapshots.

use crate::error::{
    DbError, Result, SQLSTATE_FOREIGN_KEY_VIOLATION, SQLSTATE_UNIQUE_VIOLATION, sqlstate,
};
use common::addon::{
    AddonCatalogueDto, AddonDateMode, AddonLineCalculation, AddonPricingUnit, BookingAddonSnapshot,
    CreateAddonCatalogueRequest, CreateListingAddonRequest, ListingAddonDto, MAX_LISTING_ADDONS,
    UpdateAddonCatalogueRequest, UpdateListingAddonRequest, validate_addon_unit_price,
    validate_quantity_bounds,
};
use sqlx::{PgConnection, PgExecutor, PgPool};
use std::collections::HashMap;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// 1. Admin-managed global add-on catalogue (`addon_catalogue`)
// ---------------------------------------------------------------------------

/// Lists global add-on catalogue entries ordered by `sort_order`, `created_at`, and `id`.
#[tracing::instrument(skip(executor))]
pub async fn list_addon_catalogue<'e, E>(
    executor: E,
    include_inactive: bool,
) -> Result<Vec<AddonCatalogueDto>>
where
    E: PgExecutor<'e>,
{
    Ok(sqlx::query_as!(
        AddonCatalogueDto,
        r#"
        SELECT
            id,
            slug,
            name,
            description,
            default_pricing_unit AS "default_pricing_unit: AddonPricingUnit",
            default_is_taxable,
            is_active,
            sort_order,
            created_at,
            updated_at
        FROM addon_catalogue
        WHERE ($1 OR is_active)
        ORDER BY sort_order ASC, created_at ASC, id ASC
        "#,
        include_inactive
    )
    .fetch_all(executor)
    .await?)
}

/// Retrieves a single add-on catalogue entry by ID.
#[tracing::instrument(skip(executor))]
pub async fn get_addon_catalogue_by_id<'e, E>(executor: E, id: Uuid) -> Result<AddonCatalogueDto>
where
    E: PgExecutor<'e>,
{
    Ok(sqlx::query_as!(
        AddonCatalogueDto,
        r#"
        SELECT
            id,
            slug,
            name,
            description,
            default_pricing_unit AS "default_pricing_unit: AddonPricingUnit",
            default_is_taxable,
            is_active,
            sort_order,
            created_at,
            updated_at
        FROM addon_catalogue
        WHERE id = $1
        "#,
        id
    )
    .fetch_one(executor)
    .await?)
}

/// Creates a new global add-on catalogue entry after validating text and slug bounds.
#[tracing::instrument(skip(executor, req), fields(slug = %req.slug))]
pub async fn create_addon_catalogue<'e, E>(
    executor: E,
    req: &CreateAddonCatalogueRequest,
) -> Result<AddonCatalogueDto>
where
    E: PgExecutor<'e>,
{
    let validated = req
        .clone()
        .validated()
        .map_err(|e| DbError::ValidationError(e.to_string()))?;

    sqlx::query_as!(
        AddonCatalogueDto,
        r#"
        INSERT INTO addon_catalogue (
            slug,
            name,
            description,
            default_pricing_unit,
            default_is_taxable,
            sort_order
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING
            id,
            slug,
            name,
            description,
            default_pricing_unit AS "default_pricing_unit: AddonPricingUnit",
            default_is_taxable,
            is_active,
            sort_order,
            created_at,
            updated_at
        "#,
        validated.slug,
        validated.name,
        validated.description,
        validated.default_pricing_unit as AddonPricingUnit,
        validated.default_is_taxable,
        validated.sort_order
    )
    .fetch_one(executor)
    .await
    .map_err(|e| match sqlstate(&e).as_deref() {
        Some(SQLSTATE_UNIQUE_VIOLATION) => DbError::ValidationError(format!(
            "Add-on catalogue slug '{}' already exists",
            validated.slug
        )),
        _ => DbError::Sqlx(e),
    })
}

/// Updates an existing global add-on catalogue entry. Absent fields remain unchanged.
#[tracing::instrument(skip(executor, req))]
pub async fn update_addon_catalogue<'e, E>(
    executor: E,
    id: Uuid,
    req: &UpdateAddonCatalogueRequest,
) -> Result<AddonCatalogueDto>
where
    E: PgExecutor<'e>,
{
    let validated = req
        .clone()
        .validated()
        .map_err(|e| DbError::ValidationError(e.to_string()))?;

    Ok(sqlx::query_as!(
        AddonCatalogueDto,
        r#"
        UPDATE addon_catalogue
        SET name = COALESCE($2, name),
            description = COALESCE($3, description),
            default_pricing_unit = COALESCE($4, default_pricing_unit),
            default_is_taxable = COALESCE($5, default_is_taxable),
            is_active = COALESCE($6, is_active),
            sort_order = COALESCE($7, sort_order),
            updated_at = NOW()
        WHERE id = $1
        RETURNING
            id,
            slug,
            name,
            description,
            default_pricing_unit AS "default_pricing_unit: AddonPricingUnit",
            default_is_taxable,
            is_active,
            sort_order,
            created_at,
            updated_at
        "#,
        id,
        validated.name,
        validated.description,
        validated.default_pricing_unit as Option<AddonPricingUnit>,
        validated.default_is_taxable,
        validated.is_active,
        validated.sort_order
    )
    .fetch_one(executor)
    .await?)
}

// ---------------------------------------------------------------------------
// 2. Host-configured listing add-ons (`listing_addon`)
// ---------------------------------------------------------------------------

/// Lists add-ons for a listing ordered by `sort_order`, `created_at`, and `id`.
#[tracing::instrument(skip(executor))]
pub async fn list_listing_addons<'e, E>(
    executor: E,
    listing_id: Uuid,
    include_inactive: bool,
) -> Result<Vec<ListingAddonDto>>
where
    E: PgExecutor<'e>,
{
    Ok(sqlx::query_as!(
        ListingAddonDto,
        r#"
        SELECT
            id,
            listing_id,
            catalogue_id,
            name,
            description,
            pricing_unit AS "pricing_unit: AddonPricingUnit",
            unit_price,
            is_taxable,
            min_quantity,
            max_quantity,
            date_mode AS "date_mode: AddonDateMode",
            note_prompt,
            is_active,
            sort_order,
            created_at,
            updated_at
        FROM listing_addon
        WHERE listing_id = $1
          AND ($2 OR is_active)
        ORDER BY sort_order ASC, created_at ASC, id ASC
        "#,
        listing_id,
        include_inactive
    )
    .fetch_all(executor)
    .await?)
}

/// Retrieves a single listing add-on strictly scoped to `listing_id`.
#[tracing::instrument(skip(executor))]
pub async fn get_listing_addon<'e, E>(
    executor: E,
    listing_id: Uuid,
    addon_id: Uuid,
) -> Result<ListingAddonDto>
where
    E: PgExecutor<'e>,
{
    Ok(sqlx::query_as!(
        ListingAddonDto,
        r#"
        SELECT
            id,
            listing_id,
            catalogue_id,
            name,
            description,
            pricing_unit AS "pricing_unit: AddonPricingUnit",
            unit_price,
            is_taxable,
            min_quantity,
            max_quantity,
            date_mode AS "date_mode: AddonDateMode",
            note_prompt,
            is_active,
            sort_order,
            created_at,
            updated_at
        FROM listing_addon
        WHERE id = $1 AND listing_id = $2
        "#,
        addon_id,
        listing_id
    )
    .fetch_one(executor)
    .await?)
}

async fn lock_live_listing(conn: &mut PgConnection, listing_id: Uuid, op: &str) -> Result<()> {
    sqlx::query_scalar!(
        r#"
        SELECT id
        FROM listing
        WHERE id = $1 AND deleted_at IS NULL
        FOR UPDATE
        "#,
        listing_id
    )
    .fetch_optional(conn)
    .await
    .map_err(|e| DbError::from_sqlx_contended(e, op))?
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;
    Ok(())
}

async fn ensure_active_addon_cap(conn: &mut PgConnection, listing_id: Uuid) -> Result<()> {
    let active_count = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM listing_addon
        WHERE listing_id = $1 AND is_active = true
        "#,
        listing_id
    )
    .fetch_one(conn)
    .await?;

    if active_count >= i64::try_from(MAX_LISTING_ADDONS).unwrap_or(i64::MAX) {
        return Err(DbError::ValidationError(format!(
            "Listing cannot have more than {MAX_LISTING_ADDONS} active add-ons"
        )));
    }
    Ok(())
}

/// Creates a listing add-on under `listing` `FOR UPDATE` lock.
///
/// Enforces the [`MAX_LISTING_ADDONS`] active cap per listing, validates
/// `unit_price` nullability and bounds, and forces `is_taxable` to inherit
/// `addon_catalogue.default_is_taxable` whenever `catalogue_id` is `Some`.
#[tracing::instrument(skip(pool, req))]
pub async fn create_listing_addon(
    pool: &PgPool,
    listing_id: Uuid,
    req: &CreateListingAddonRequest,
) -> Result<ListingAddonDto> {
    let validated = req
        .clone()
        .validated()
        .map_err(|e| DbError::ValidationError(e.to_string()))?;

    let mut tx = pool.begin().await?;
    lock_live_listing(&mut tx, listing_id, "create listing add-on").await?;
    ensure_active_addon_cap(&mut tx, listing_id).await?;

    let is_taxable = if let Some(catalogue_id) = validated.catalogue_id {
        let cat = sqlx::query!(
            r#"
            SELECT default_is_taxable, is_active
            FROM addon_catalogue
            WHERE id = $1
            "#,
            catalogue_id
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            DbError::ValidationError("Referenced add-on catalogue entry does not exist".to_string())
        })?;

        if !cat.is_active {
            return Err(DbError::ValidationError(
                "Referenced add-on catalogue entry is inactive".to_string(),
            ));
        }
        cat.default_is_taxable
    } else {
        validated.is_taxable
    };

    let created = sqlx::query_as!(
        ListingAddonDto,
        r#"
        INSERT INTO listing_addon (
            listing_id,
            catalogue_id,
            name,
            description,
            pricing_unit,
            unit_price,
            is_taxable,
            min_quantity,
            max_quantity,
            date_mode,
            note_prompt,
            sort_order
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
        RETURNING
            id,
            listing_id,
            catalogue_id,
            name,
            description,
            pricing_unit AS "pricing_unit: AddonPricingUnit",
            unit_price,
            is_taxable,
            min_quantity,
            max_quantity,
            date_mode AS "date_mode: AddonDateMode",
            note_prompt,
            is_active,
            sort_order,
            created_at,
            updated_at
        "#,
        listing_id,
        validated.catalogue_id,
        validated.name,
        validated.description,
        validated.pricing_unit as AddonPricingUnit,
        validated.unit_price,
        is_taxable,
        validated.min_quantity,
        validated.max_quantity,
        validated.date_mode as AddonDateMode,
        validated.note_prompt,
        validated.sort_order
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| match sqlstate(&e).as_deref() {
        Some(SQLSTATE_UNIQUE_VIOLATION) => DbError::ValidationError(
            "This catalogue add-on is already configured for this listing".to_string(),
        ),
        Some(SQLSTATE_FOREIGN_KEY_VIOLATION) => {
            DbError::ValidationError("Invalid listing or add-on catalogue reference".to_string())
        }
        _ => DbError::Sqlx(e),
    })?;

    tx.commit().await?;
    Ok(created)
}

/// Updates a listing add-on under deterministic `listing -> listing_addon` `FOR UPDATE` locks.
///
/// Scopes lookup and update strictly to `WHERE id = $1 AND listing_id = $2`,
/// enforces `catalogue_id` `is_taxable` inheritance, validates combined
/// `pricing_unit` / `unit_price` nullability and `min_quantity` / `max_quantity`
/// bounds, and checks [`MAX_LISTING_ADDONS`] on reactivation.
#[tracing::instrument(skip(pool, req))]
pub async fn update_listing_addon(
    pool: &PgPool,
    listing_id: Uuid,
    addon_id: Uuid,
    req: &UpdateListingAddonRequest,
) -> Result<ListingAddonDto> {
    let validated = req
        .clone()
        .validated()
        .map_err(|e| DbError::ValidationError(e.to_string()))?;

    let mut tx = pool.begin().await?;
    lock_live_listing(&mut tx, listing_id, "update listing add-on").await?;

    let existing = sqlx::query_as!(
        ListingAddonDto,
        r#"
        SELECT
            id,
            listing_id,
            catalogue_id,
            name,
            description,
            pricing_unit AS "pricing_unit: AddonPricingUnit",
            unit_price,
            is_taxable,
            min_quantity,
            max_quantity,
            date_mode AS "date_mode: AddonDateMode",
            note_prompt,
            is_active,
            sort_order,
            created_at,
            updated_at
        FROM listing_addon
        WHERE id = $1 AND listing_id = $2
        FOR UPDATE
        "#,
        addon_id,
        listing_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| DbError::from_sqlx_contended(e, "lock listing add-on for update"))?
    .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))?;

    let next_name = validated.name.unwrap_or(existing.name);
    let next_description = validated.description.unwrap_or(existing.description);
    let next_pricing_unit = validated.pricing_unit.unwrap_or(existing.pricing_unit);

    let raw_next_unit_price = match next_pricing_unit {
        AddonPricingUnit::QuoteOnRequest => validated.unit_price,
        _ => validated.unit_price.or(existing.unit_price),
    };
    let next_unit_price = validate_addon_unit_price(next_pricing_unit, raw_next_unit_price)
        .map_err(|e| DbError::ValidationError(e.to_string()))?;

    let next_is_taxable = if let Some(catalogue_id) = existing.catalogue_id {
        sqlx::query_scalar!(
            r#"
            SELECT default_is_taxable
            FROM addon_catalogue
            WHERE id = $1
            "#,
            catalogue_id
        )
        .fetch_one(&mut *tx)
        .await?
    } else {
        validated.is_taxable.unwrap_or(existing.is_taxable)
    };

    let next_min_quantity = validated.min_quantity.unwrap_or(existing.min_quantity);
    let next_max_quantity = validated.max_quantity.unwrap_or(existing.max_quantity);
    validate_quantity_bounds(next_min_quantity, next_max_quantity)
        .map_err(|e| DbError::ValidationError(e.to_string()))?;

    let next_date_mode = validated.date_mode.unwrap_or(existing.date_mode);
    let next_note_prompt = match validated.note_prompt {
        Some(prompt) if prompt.is_empty() => None,
        Some(prompt) => Some(prompt),
        None => existing.note_prompt,
    };
    let next_is_active = validated.is_active.unwrap_or(existing.is_active);
    let next_sort_order = validated.sort_order.unwrap_or(existing.sort_order);

    if !existing.is_active && next_is_active {
        ensure_active_addon_cap(&mut tx, listing_id).await?;
    }

    let updated = sqlx::query_as!(
        ListingAddonDto,
        r#"
        UPDATE listing_addon
        SET name = $3,
            description = $4,
            pricing_unit = $5,
            unit_price = $6,
            is_taxable = $7,
            min_quantity = $8,
            max_quantity = $9,
            date_mode = $10,
            note_prompt = $11,
            is_active = $12,
            sort_order = $13,
            updated_at = NOW()
        WHERE id = $1 AND listing_id = $2
        RETURNING
            id,
            listing_id,
            catalogue_id,
            name,
            description,
            pricing_unit AS "pricing_unit: AddonPricingUnit",
            unit_price,
            is_taxable,
            min_quantity,
            max_quantity,
            date_mode AS "date_mode: AddonDateMode",
            note_prompt,
            is_active,
            sort_order,
            created_at,
            updated_at
        "#,
        addon_id,
        listing_id,
        next_name,
        next_description,
        next_pricing_unit as AddonPricingUnit,
        next_unit_price,
        next_is_taxable,
        next_min_quantity,
        next_max_quantity,
        next_date_mode as AddonDateMode,
        next_note_prompt,
        next_is_active,
        next_sort_order
    )
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(updated)
}

// ---------------------------------------------------------------------------
// 3. Immutable booking add-on snapshots (`booking_addon`)
// ---------------------------------------------------------------------------

/// Persists calculated add-on snapshots onto `booking_addon` within an active transaction.
#[tracing::instrument(skip(conn, addons))]
pub async fn insert_booking_addons(
    conn: &mut PgConnection,
    booking_id: Uuid,
    addons: &[AddonLineCalculation],
) -> Result<Vec<BookingAddonSnapshot>> {
    if addons.is_empty() {
        return Ok(Vec::new());
    }

    let mut inserted = Vec::with_capacity(addons.len());
    for line in addons {
        let row = sqlx::query_as!(
            BookingAddonSnapshot,
            r#"
            INSERT INTO booking_addon (
                booking_id,
                listing_addon_id,
                catalogue_id,
                name,
                pricing_unit,
                unit_price_listing,
                unit_price_payment,
                quantity,
                nights,
                guests,
                service_date,
                guest_note,
                is_taxable,
                line_subtotal,
                line_tax
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
            RETURNING
                id,
                booking_id,
                listing_addon_id,
                catalogue_id,
                name,
                pricing_unit AS "pricing_unit: AddonPricingUnit",
                unit_price_listing,
                unit_price_payment,
                quantity,
                nights,
                guests,
                service_date,
                guest_note,
                is_taxable,
                line_subtotal,
                line_tax,
                created_at
            "#,
            booking_id,
            line.listing_addon_id,
            line.catalogue_id,
            line.name,
            line.pricing_unit as AddonPricingUnit,
            line.unit_price_listing,
            line.unit_price_payment,
            line.quantity,
            line.nights,
            line.guests,
            line.service_date,
            line.guest_note,
            line.is_taxable,
            line.line_subtotal,
            line.line_tax
        )
        .fetch_one(&mut *conn)
        .await?;
        inserted.push(row);
    }

    Ok(inserted)
}

/// Retrieves all snapshotted add-ons for a single booking in insertion order.
#[tracing::instrument(skip(executor))]
pub async fn get_booking_addons<'e, E>(
    executor: E,
    booking_id: Uuid,
) -> Result<Vec<BookingAddonSnapshot>>
where
    E: PgExecutor<'e>,
{
    Ok(sqlx::query_as!(
        BookingAddonSnapshot,
        r#"
        SELECT
            id,
            booking_id,
            listing_addon_id,
            catalogue_id,
            name,
            pricing_unit AS "pricing_unit: AddonPricingUnit",
            unit_price_listing,
            unit_price_payment,
            quantity,
            nights,
            guests,
            service_date,
            guest_note,
            is_taxable,
            line_subtotal,
            line_tax,
            created_at
        FROM booking_addon
        WHERE booking_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
        booking_id
    )
    .fetch_all(executor)
    .await?)
}

/// Batch-loads snapshotted add-ons for multiple bookings in a single `ANY($1)` query.
#[tracing::instrument(skip(executor, booking_ids))]
pub async fn get_booking_addons_batch<'e, E>(
    executor: E,
    booking_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<BookingAddonSnapshot>>>
where
    E: PgExecutor<'e>,
{
    if booking_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let rows = sqlx::query_as!(
        BookingAddonSnapshot,
        r#"
        SELECT
            id,
            booking_id,
            listing_addon_id,
            catalogue_id,
            name,
            pricing_unit AS "pricing_unit: AddonPricingUnit",
            unit_price_listing,
            unit_price_payment,
            quantity,
            nights,
            guests,
            service_date,
            guest_note,
            is_taxable,
            line_subtotal,
            line_tax,
            created_at
        FROM booking_addon
        WHERE booking_id = ANY($1)
        ORDER BY booking_id ASC, created_at ASC, id ASC
        "#,
        booking_ids
    )
    .fetch_all(executor)
    .await?;

    let mut grouped: HashMap<Uuid, Vec<BookingAddonSnapshot>> = HashMap::new();
    for row in rows {
        grouped.entry(row.booking_id).or_default().push(row);
    }
    Ok(grouped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{SQLSTATE_FOREIGN_KEY_VIOLATION, SQLSTATE_RESTRICT_VIOLATION};
    use chrono::NaiveDate;
    use rust_decimal_macros::dec;
    use sqlx_db_tester::TestPg;
    use std::env;
    use std::path::Path;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    fn db_url() -> String {
        dotenvy::dotenv().ok();
        env::var(crate::DATABASE_URL_ENV).unwrap_or_else(|_| {
            "postgres://postgres:password@localhost:5432/our_places".to_string()
        })
    }

    fn migrated_db() -> TestPg {
        TestPg::new(db_url(), Path::new("migrations"))
    }

    async fn seed_user(pool: &PgPool) -> Result<Uuid> {
        Ok(sqlx::query_scalar!(
            r#"
            INSERT INTO "user" (email, password_hash, first_name, last_name, slug)
            VALUES (
                'addon-' || gen_random_uuid() || '@example.com',
                'hash',
                'Addon',
                'Tester',
                'addon-' || replace(gen_random_uuid()::text, '-', '')
            )
            RETURNING id
            "#
        )
        .fetch_one(pool)
        .await?)
    }

    async fn seed_listing(pool: &PgPool, host_id: Uuid) -> Result<Uuid> {
        Ok(sqlx::query_scalar!(
            r#"
            INSERT INTO listing (is_active, name, listing_structure_id, country, added_at, user_id, slug)
            VALUES (
                TRUE,
                'Villa ' || gen_random_uuid(),
                1,
                'Jamaica',
                NOW(),
                $1,
                'villa-' || replace(gen_random_uuid()::text, '-', '')
            )
            RETURNING id
            "#,
            host_id
        )
        .fetch_one(pool)
        .await?)
    }

    async fn seed_booking(pool: &PgPool, guest_id: Uuid, listing_id: Uuid) -> Result<Uuid> {
        Ok(sqlx::query_scalar!(
            r#"
            INSERT INTO booking (
                confirmation_code, guest_id, listing_id, date_from, date_to,
                daily_rate, number_of_persons, total_days, sub_total_price,
                total_price, cancellation_policy, status
            )
            VALUES (
                upper(substr(md5(random()::text), 1, 10)),
                $1,
                $2,
                '2030-03-01',
                '2030-03-04',
                250,
                2,
                3,
                750,
                750,
                'flexible',
                'confirmed'
            )
            RETURNING id
            "#,
            guest_id,
            listing_id
        )
        .fetch_one(pool)
        .await?)
    }

    fn custom_addon_request(name: &str) -> CreateListingAddonRequest {
        CreateListingAddonRequest {
            catalogue_id: None,
            name: name.to_string(),
            description: "Custom service".to_string(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price: Some(dec!(75.00)),
            is_taxable: false,
            min_quantity: 1,
            max_quantity: 5,
            date_mode: AddonDateMode::Optional,
            note_prompt: Some("Special instructions".to_string()),
            sort_order: 10,
        }
    }

    #[tokio::test]
    async fn addon_catalogue_crud_and_seeded_types() -> TestResult {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;

        let seeded = list_addon_catalogue(&pool, false).await?;
        let seeded_slugs: Vec<&str> = seeded.iter().map(|c| c.slug.as_str()).collect();
        assert_eq!(
            seeded_slugs,
            vec![
                "airport_transfer",
                "private_chef",
                "excursions",
                "grocery_pre_stocking",
                "extra_housekeeping",
            ]
        );
        assert!(seeded.iter().all(|c| c.is_active));

        let fetched = get_addon_catalogue_by_id(&pool, seeded[0].id).await?;
        assert_eq!(fetched.slug, "airport_transfer");
        assert_eq!(fetched.default_pricing_unit, AddonPricingUnit::PerTrip);
        assert!(fetched.default_is_taxable);

        let created = create_addon_catalogue(
            &pool,
            &CreateAddonCatalogueRequest {
                slug: "  spa_massage ".to_string(),
                name: "In-Villa Massage".to_string(),
                description: "60-minute deep tissue massage.".to_string(),
                default_pricing_unit: AddonPricingUnit::PerPerson,
                default_is_taxable: false,
                sort_order: 6,
            },
        )
        .await?;
        assert_eq!(created.slug, "spa_massage");
        assert!(!created.default_is_taxable);
        assert!(created.is_active);

        let dup_res = create_addon_catalogue(
            &pool,
            &CreateAddonCatalogueRequest {
                slug: "spa_massage".to_string(),
                name: "Duplicate".to_string(),
                description: String::default(),
                default_pricing_unit: AddonPricingUnit::PerStay,
                default_is_taxable: true,
                sort_order: 7,
            },
        )
        .await;
        assert!(matches!(dup_res, Err(DbError::ValidationError(_))));

        let updated = update_addon_catalogue(
            &pool,
            created.id,
            &UpdateAddonCatalogueRequest {
                name: Some("Luxury Massage".to_string()),
                default_is_taxable: Some(true),
                is_active: Some(false),
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(updated.name, "Luxury Massage");
        assert!(updated.default_is_taxable);
        assert!(!updated.is_active);

        let active_only = list_addon_catalogue(&pool, false).await?;
        assert!(!active_only.iter().any(|c| c.id == created.id));

        let with_inactive = list_addon_catalogue(&pool, true).await?;
        assert!(with_inactive.iter().any(|c| c.id == created.id));
        Ok(())
    }

    #[tokio::test]
    async fn listing_addon_inheritance_isolation_unit_switching_and_cap() -> TestResult {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let host = seed_user(&pool).await?;
        let listing_a = seed_listing(&pool, host).await?;
        let listing_b = seed_listing(&pool, host).await?;

        let catalogue = list_addon_catalogue(&pool, false).await?;
        let transfer = catalogue
            .iter()
            .find(|c| c.slug == "airport_transfer")
            .ok_or("missing airport_transfer seed")?;
        assert!(transfer.default_is_taxable);

        // Catalogue-backed add-on ignores client `is_taxable = false` and inherits `true`.
        let cat_addon = create_listing_addon(
            &pool,
            listing_a,
            &CreateListingAddonRequest {
                catalogue_id: Some(transfer.id),
                name: "MBJ Airport Pickup".to_string(),
                description: "Private van transfer".to_string(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price: Some(dec!(120.00)),
                is_taxable: false,
                min_quantity: 1,
                max_quantity: 4,
                date_mode: AddonDateMode::Required,
                note_prompt: Some("Flight number".to_string()),
                sort_order: 1,
            },
        )
        .await?;
        assert!(cat_addon.is_taxable);

        // Update attempts to override `is_taxable` to false on a catalogue add-on must remain inherited.
        let cat_updated = update_listing_addon(
            &pool,
            listing_a,
            cat_addon.id,
            &UpdateListingAddonRequest {
                is_taxable: Some(false),
                unit_price: Some(dec!(135.50)),
                ..Default::default()
            },
        )
        .await?;
        assert!(cat_updated.is_taxable);
        assert_eq!(cat_updated.unit_price, Some(dec!(135.50)));

        // Custom add-on honours `is_taxable: false` and allows toggling it to `true`.
        let custom =
            create_listing_addon(&pool, listing_a, &custom_addon_request("Kayak Rental")).await?;
        assert!(!custom.is_taxable);

        let custom_updated = update_listing_addon(
            &pool,
            listing_a,
            custom.id,
            &UpdateListingAddonRequest {
                is_taxable: Some(true),
                note_prompt: Some("   ".to_string()),
                ..Default::default()
            },
        )
        .await?;
        assert!(custom_updated.is_taxable);
        assert_eq!(custom_updated.note_prompt, None);

        // Switching fixed -> QuoteOnRequest with `unit_price: Some(...)` fails; with `None` clears price.
        let bad_switch = update_listing_addon(
            &pool,
            listing_a,
            custom.id,
            &UpdateListingAddonRequest {
                pricing_unit: Some(AddonPricingUnit::QuoteOnRequest),
                unit_price: Some(dec!(10.00)),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(bad_switch, Err(DbError::ValidationError(_))));

        let to_quote = update_listing_addon(
            &pool,
            listing_a,
            custom.id,
            &UpdateListingAddonRequest {
                pricing_unit: Some(AddonPricingUnit::QuoteOnRequest),
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(to_quote.pricing_unit, AddonPricingUnit::QuoteOnRequest);
        assert_eq!(to_quote.unit_price, None);

        // Switching QuoteOnRequest -> Fixed without a price fails; with a price succeeds.
        let missing_price = update_listing_addon(
            &pool,
            listing_a,
            custom.id,
            &UpdateListingAddonRequest {
                pricing_unit: Some(AddonPricingUnit::PerNight),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(missing_price, Err(DbError::ValidationError(_))));

        let back_to_fixed = update_listing_addon(
            &pool,
            listing_a,
            custom.id,
            &UpdateListingAddonRequest {
                pricing_unit: Some(AddonPricingUnit::PerNight),
                unit_price: Some(dec!(40.00)),
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(back_to_fixed.pricing_unit, AddonPricingUnit::PerNight);
        assert_eq!(back_to_fixed.unit_price, Some(dec!(40.00)));

        // Cross-listing isolation (`WHERE id = $1 AND listing_id = $2`).
        let cross_get = get_listing_addon(&pool, listing_b, cat_addon.id).await;
        assert!(matches!(
            cross_get,
            Err(DbError::Sqlx(sqlx::Error::RowNotFound))
        ));

        let cross_update = update_listing_addon(
            &pool,
            listing_b,
            cat_addon.id,
            &UpdateListingAddonRequest {
                name: Some("Hijacked".to_string()),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(
            cross_update,
            Err(DbError::Sqlx(sqlx::Error::RowNotFound))
        ));
        let intact = get_listing_addon(&pool, listing_a, cat_addon.id).await?;
        assert_eq!(intact.name, "MBJ Airport Pickup");

        // Deactivated catalogue entries cannot be newly attached to listings.
        let deactivated_cat = update_addon_catalogue(
            &pool,
            catalogue[1].id,
            &UpdateAddonCatalogueRequest {
                is_active: Some(false),
                ..Default::default()
            },
        )
        .await?;
        assert!(!deactivated_cat.is_active);
        let inactive_cat_res = create_listing_addon(
            &pool,
            listing_b,
            &CreateListingAddonRequest {
                catalogue_id: Some(deactivated_cat.id),
                name: "Private Chef".to_string(),
                description: String::default(),
                pricing_unit: AddonPricingUnit::QuoteOnRequest,
                unit_price: None,
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 1,
                date_mode: AddonDateMode::None,
                note_prompt: None,
                sort_order: 1,
            },
        )
        .await;
        assert!(matches!(inactive_cat_res, Err(DbError::ValidationError(_))));

        // Listing A already has 2 active add-ons (`cat_addon`, `custom`). Fill to 50.
        for idx in 3..=MAX_LISTING_ADDONS {
            let mut req = custom_addon_request(&format!("Service {idx}"));
            req.sort_order = i32::try_from(idx)?;
            create_listing_addon(&pool, listing_a, &req).await?;
        }

        let list_active = list_listing_addons(&pool, listing_a, false).await?;
        assert_eq!(list_active.len(), MAX_LISTING_ADDONS);
        // Ordered by sort_order, created_at: `cat_addon` has sort_order 1, `Service 3` has 3, `custom` has 10.
        assert_eq!(list_active[0].id, cat_addon.id);

        // 51st active add-on is rejected.
        let over_cap =
            create_listing_addon(&pool, listing_a, &custom_addon_request("Overflow 51")).await;
        assert!(matches!(over_cap, Err(DbError::ValidationError(_))));

        // Soft-deactivate `custom`, allowing a 50th active add-on to be added, then fail reactivation.
        update_listing_addon(
            &pool,
            listing_a,
            custom.id,
            &UpdateListingAddonRequest {
                is_active: Some(false),
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(
            list_listing_addons(&pool, listing_a, false).await?.len(),
            49
        );
        assert_eq!(list_listing_addons(&pool, listing_a, true).await?.len(), 50);

        let replacement =
            create_listing_addon(&pool, listing_a, &custom_addon_request("Replacement 50")).await?;
        assert!(replacement.is_active);
        assert_eq!(
            list_listing_addons(&pool, listing_a, false).await?.len(),
            MAX_LISTING_ADDONS
        );

        let reactivate = update_listing_addon(
            &pool,
            listing_a,
            custom.id,
            &UpdateListingAddonRequest {
                is_active: Some(true),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(reactivate, Err(DbError::ValidationError(_))));
        Ok(())
    }

    #[tokio::test]
    async fn booking_addon_insert_batch_read_and_on_delete_restrict() -> TestResult {
        let test_db = migrated_db();
        let pool = test_db.get_pool().await;
        let host = seed_user(&pool).await?;
        let guest = seed_user(&pool).await?;
        let listing = seed_listing(&pool, host).await?;

        let catalogue = list_addon_catalogue(&pool, false).await?;
        let transfer_cat = catalogue
            .iter()
            .find(|c| c.slug == "airport_transfer")
            .ok_or("missing airport_transfer seed")?;

        let transfer_addon = create_listing_addon(
            &pool,
            listing,
            &CreateListingAddonRequest {
                catalogue_id: Some(transfer_cat.id),
                name: "Airport Transfer".to_string(),
                description: "Round-trip transfer".to_string(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price: Some(dec!(100.00)),
                is_taxable: true,
                min_quantity: 1,
                max_quantity: 4,
                date_mode: AddonDateMode::Optional,
                note_prompt: None,
                sort_order: 1,
            },
        )
        .await?;

        let custom_addon =
            create_listing_addon(&pool, listing, &custom_addon_request("Cribs & Highchair"))
                .await?;

        let booking_1 = seed_booking(&pool, guest, listing).await?;
        let booking_2 = seed_booking(&pool, guest, listing).await?;
        let booking_empty = Uuid::new_v4();

        let service_date = NaiveDate::from_ymd_opt(2030, 3, 2).ok_or("valid date")?;
        let lines_1 = vec![
            AddonLineCalculation {
                listing_addon_id: transfer_addon.id,
                catalogue_id: Some(transfer_cat.id),
                name: transfer_addon.name.clone(),
                pricing_unit: AddonPricingUnit::PerTrip,
                unit_price_listing: dec!(100.00),
                unit_price_payment: dec!(100.00),
                quantity: 2,
                nights: 3,
                guests: 2,
                service_date: Some(service_date),
                guest_note: Some("AA1234 arriving 14:30".to_string()),
                is_taxable: true,
                line_subtotal: dec!(200.00),
                line_tax: dec!(30.00),
            },
            AddonLineCalculation {
                listing_addon_id: custom_addon.id,
                catalogue_id: None,
                name: custom_addon.name.clone(),
                pricing_unit: AddonPricingUnit::PerStay,
                unit_price_listing: dec!(75.00),
                unit_price_payment: dec!(75.00),
                quantity: 1,
                nights: 3,
                guests: 2,
                service_date: None,
                guest_note: None,
                is_taxable: false,
                line_subtotal: dec!(75.00),
                line_tax: dec!(0.00),
            },
        ];

        let lines_2 = vec![AddonLineCalculation {
            listing_addon_id: custom_addon.id,
            catalogue_id: None,
            name: custom_addon.name.clone(),
            pricing_unit: AddonPricingUnit::PerStay,
            unit_price_listing: dec!(75.00),
            unit_price_payment: dec!(75.00),
            quantity: 1,
            nights: 3,
            guests: 2,
            service_date: None,
            guest_note: None,
            is_taxable: false,
            line_subtotal: dec!(75.00),
            line_tax: dec!(0.00),
        }];

        let mut tx = pool.begin().await?;
        let empty_inserted = insert_booking_addons(&mut tx, booking_empty, &[]).await?;
        assert!(empty_inserted.is_empty());

        let inserted_1 = insert_booking_addons(&mut tx, booking_1, &lines_1).await?;
        let inserted_2 = insert_booking_addons(&mut tx, booking_2, &lines_2).await?;
        tx.commit().await?;

        assert_eq!(inserted_1.len(), 2);
        assert_eq!(inserted_2.len(), 1);

        let fetched_1 = get_booking_addons(&pool, booking_1).await?;
        assert_eq!(fetched_1.len(), 2);
        assert_eq!(fetched_1[0].name, "Airport Transfer");
        assert_eq!(fetched_1[0].service_date, Some(service_date));
        assert_eq!(
            fetched_1[0].guest_note.as_deref(),
            Some("AA1234 arriving 14:30")
        );
        assert_eq!(fetched_1[0].line_subtotal, dec!(200.00));
        assert_eq!(fetched_1[0].line_tax, dec!(30.00));
        assert_eq!(fetched_1[1].line_subtotal, dec!(75.00));
        assert_eq!(fetched_1[1].line_tax, dec!(0.00));

        assert!(get_booking_addons_batch(&pool, &[]).await?.is_empty());
        let batch = get_booking_addons_batch(&pool, &[booking_1, booking_2, booking_empty]).await?;
        assert_eq!(batch.get(&booking_1).map(Vec::len), Some(2));
        assert_eq!(batch.get(&booking_2).map(Vec::len), Some(1));
        assert!(!batch.contains_key(&booking_empty));

        // `ON DELETE RESTRICT` prevents deleting a referenced `listing_addon` or `addon_catalogue`.
        let del_listing_addon = sqlx::query("DELETE FROM listing_addon WHERE id = $1")
            .bind(transfer_addon.id)
            .execute(&pool)
            .await;
        let del_la_code = del_listing_addon.as_ref().err().and_then(sqlstate);
        assert!(
            matches!(
                del_la_code.as_deref(),
                Some(SQLSTATE_FOREIGN_KEY_VIOLATION | SQLSTATE_RESTRICT_VIOLATION)
            ),
            "expected FK/RESTRICT violation deleting listing_addon, got {del_listing_addon:?}"
        );

        let del_catalogue = sqlx::query("DELETE FROM addon_catalogue WHERE id = $1")
            .bind(transfer_cat.id)
            .execute(&pool)
            .await;
        let del_cat_code = del_catalogue.as_ref().err().and_then(sqlstate);
        assert!(
            matches!(
                del_cat_code.as_deref(),
                Some(SQLSTATE_FOREIGN_KEY_VIOLATION | SQLSTATE_RESTRICT_VIOLATION)
            ),
            "expected FK/RESTRICT violation deleting addon_catalogue, got {del_catalogue:?}"
        );

        Ok(())
    }
}
