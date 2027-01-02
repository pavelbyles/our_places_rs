//! Integration, authorization, and IDOR tests for add-on catalogue and listing add-on endpoints.

use crate::apis::configure_routes;
use crate::authz_tests::{bearer, listing_of, settings, test_db, user_with};
use actix_web::http::{Method, StatusCode};
use actix_web::{App, test, web};
use common::addon::{AddonCatalogueDto, AddonDateMode, AddonPricingUnit, ListingAddonDto};
use common::models::ListingDetails;
use rust_decimal_macros::dec;
use uuid::Uuid;

fn request(
    method: Method,
    uri: &str,
    body: Option<&serde_json::Value>,
    auth: Option<(&'static str, String)>,
) -> actix_http::Request {
    let mut req = test::TestRequest::default().method(method).uri(uri);
    if let Some(header) = auth {
        req = req.insert_header(header);
    }
    match body {
        Some(json) => req.set_json(json).to_request(),
        None => req.to_request(),
    }
}

#[actix_web::test]
async fn admin_addon_catalogue_rbac_and_lifecycle() {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user_with(&pool, "ARRAY['host']").await;
    let guest = user_with(&pool, "ARRAY['booker']").await;
    let admin = user_with(&pool, "ARRAY['admin']").await;

    let app = test::init_service(
        App::new()
            .app_data(crate::location_key::test_key_data())
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(settings()))
            .configure(configure_routes),
    )
    .await;

    // Unauthenticated & guest callers are rejected on GET /api/v1/addon-catalogue.
    let resp = test::call_service(
        &app,
        request(Method::GET, "/api/v1/addon-catalogue", None, None),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = test::call_service(
        &app,
        request(
            Method::GET,
            "/api/v1/addon-catalogue",
            None,
            Some(bearer(guest)),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Host can read seeded active catalogue items.
    let resp = test::call_service(
        &app,
        request(
            Method::GET,
            "/api/v1/addon-catalogue",
            None,
            Some(bearer(host)),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let seeded: Vec<AddonCatalogueDto> = test::read_body_json(resp).await;
    assert!(seeded.len() >= 5);
    assert!(seeded.iter().all(|c| c.is_active));

    let create_payload = serde_json::json!({
        "slug": "butler_service",
        "name": "Dedicated Butler",
        "description": "Full-day private butler service",
        "default_pricing_unit": "per_night",
        "default_is_taxable": true,
        "sort_order": 20
    });

    // Unauthenticated & non-admin callers get 401/403 on POST/PATCH /api/v1/admin/addon-catalogue.
    let resp = test::call_service(
        &app,
        request(
            Method::POST,
            "/api/v1/admin/addon-catalogue",
            Some(&create_payload),
            None,
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    for non_admin in [host, guest] {
        let resp = test::call_service(
            &app,
            request(
                Method::POST,
                "/api/v1/admin/addon-catalogue",
                Some(&create_payload),
                Some(bearer(non_admin)),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let resp = test::call_service(
            &app,
            request(
                Method::PATCH,
                &format!("/api/v1/admin/addon-catalogue/{}", seeded[0].id),
                Some(&serde_json::json!({ "name": "Hijacked" })),
                Some(bearer(non_admin)),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    // Admin creates a new catalogue entry (201), duplicate slug is rejected (400/409).
    let resp = test::call_service(
        &app,
        request(
            Method::POST,
            "/api/v1/admin/addon-catalogue",
            Some(&create_payload),
            Some(bearer(admin)),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: AddonCatalogueDto = test::read_body_json(resp).await;
    assert_eq!(created.slug, "butler_service");
    assert!(created.is_active);

    let dup_resp = test::call_service(
        &app,
        request(
            Method::POST,
            "/api/v1/admin/addon-catalogue",
            Some(&create_payload),
            Some(bearer(admin)),
        ),
    )
    .await;
    assert!(
        matches!(
            dup_resp.status(),
            StatusCode::BAD_REQUEST | StatusCode::CONFLICT
        ),
        "unexpected duplicate slug status: {}",
        dup_resp.status()
    );

    // Admin updates & soft-deactivates the entry (200); missing id returns 404.
    let resp = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/admin/addon-catalogue/{}", created.id),
            Some(&serde_json::json!({
                "name": "Executive Butler",
                "is_active": false
            })),
            Some(bearer(admin)),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let updated: AddonCatalogueDto = test::read_body_json(resp).await;
    assert_eq!(updated.name, "Executive Butler");
    assert!(!updated.is_active);

    let missing_resp = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/admin/addon-catalogue/{}", Uuid::now_v7()),
            Some(&serde_json::json!({ "name": "Missing" })),
            Some(bearer(admin)),
        ),
    )
    .await;
    assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);

    // Host requesting `?include_inactive=true` still receives active items only;
    // admin requesting `?include_inactive=true` receives the deactivated item.
    let host_resp = test::call_service(
        &app,
        request(
            Method::GET,
            "/api/v1/addon-catalogue?include_inactive=true",
            None,
            Some(bearer(host)),
        ),
    )
    .await;
    assert_eq!(host_resp.status(), StatusCode::OK);
    let host_items: Vec<AddonCatalogueDto> = test::read_body_json(host_resp).await;
    assert!(!host_items.iter().any(|c| c.id == created.id));

    let admin_resp = test::call_service(
        &app,
        request(
            Method::GET,
            "/api/v1/addon-catalogue?include_inactive=true",
            None,
            Some(bearer(admin)),
        ),
    )
    .await;
    assert_eq!(admin_resp.status(), StatusCode::OK);
    let admin_items: Vec<AddonCatalogueDto> = test::read_body_json(admin_resp).await;
    assert!(admin_items.iter().any(|c| c.id == created.id));
}

#[actix_web::test]
async fn listing_addons_authz_idor_inheritance_unit_switching_and_detail_hydration() {
    let db = test_db();
    let pool = db.get_pool().await;
    let owner = user_with(&pool, "ARRAY['host']").await;
    let other_host = user_with(&pool, "ARRAY['host']").await;
    let guest = user_with(&pool, "ARRAY['booker']").await;
    let admin = user_with(&pool, "ARRAY['admin']").await;
    let listing_a = listing_of(&pool, owner).await;
    let listing_b = listing_of(&pool, owner).await;
    let listing_other = listing_of(&pool, other_host).await;

    let app = test::init_service(
        App::new()
            .app_data(crate::location_key::test_key_data())
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(settings()))
            .configure(configure_routes),
    )
    .await;

    // Fetch seeded taxable catalogue item (`airport_transfer`, default_is_taxable = true).
    let cat_resp = test::call_service(
        &app,
        request(
            Method::GET,
            "/api/v1/addon-catalogue",
            None,
            Some(bearer(owner)),
        ),
    )
    .await;
    let catalogue: Vec<AddonCatalogueDto> = test::read_body_json(cat_resp).await;
    let transfer_cat = catalogue
        .iter()
        .find(|c| c.slug == "airport_transfer")
        .expect("seeded airport_transfer");
    assert!(transfer_cat.default_is_taxable);

    // 1. Catalogue `is_taxable` inheritance override attempt (`is_taxable: false`) is ignored.
    let cat_create_body = serde_json::json!({
        "catalogue_id": transfer_cat.id,
        "name": "MBJ VIP Transfer",
        "description": "Private SUV pickup",
        "pricing_unit": "per_trip",
        "unit_price": "140.00",
        "is_taxable": false,
        "min_quantity": 1,
        "max_quantity": 4,
        "date_mode": "required",
        "note_prompt": "Flight number",
        "sort_order": 1
    });

    // Non-owner and guest receive 403 on POST; unauthenticated receives 401.
    let resp = test::call_service(
        &app,
        request(
            Method::POST,
            &format!("/api/v1/listings/{listing_a}/addons"),
            Some(&cat_create_body),
            None,
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    for caller in [other_host, guest] {
        let resp = test::call_service(
            &app,
            request(
                Method::POST,
                &format!("/api/v1/listings/{listing_a}/addons"),
                Some(&cat_create_body),
                Some(bearer(caller)),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    let resp = test::call_service(
        &app,
        request(
            Method::POST,
            &format!("/api/v1/listings/{listing_a}/addons"),
            Some(&cat_create_body),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let transfer_addon: ListingAddonDto = test::read_body_json(resp).await;
    assert!(
        transfer_addon.is_taxable,
        "catalogue add-on must inherit default_is_taxable = true"
    );
    assert_eq!(transfer_addon.date_mode, AddonDateMode::Required);

    // Attempt to override `is_taxable: false` via PATCH is also ignored.
    let resp = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", transfer_addon.id),
            Some(&serde_json::json!({ "is_taxable": false, "unit_price": "155.00" })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let transfer_updated: ListingAddonDto = test::read_body_json(resp).await;
    assert!(transfer_updated.is_taxable);
    assert_eq!(transfer_updated.unit_price, Some(dec!(155.00)));

    // 2. Custom add-on honours configurable `is_taxable: false` and can toggle to `true`.
    let resp = test::call_service(
        &app,
        request(
            Method::POST,
            &format!("/api/v1/listings/{listing_a}/addons"),
            Some(&serde_json::json!({
                "name": "Kayak Rental",
                "description": "Tandem sea kayaks",
                "pricing_unit": "per_stay",
                "unit_price": "60.00",
                "is_taxable": false,
                "sort_order": 2
            })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let custom_addon: ListingAddonDto = test::read_body_json(resp).await;
    assert!(!custom_addon.is_taxable);

    let resp = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", custom_addon.id),
            Some(&serde_json::json!({ "is_taxable": true })),
            Some(bearer(admin)),
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let custom_updated: ListingAddonDto = test::read_body_json(resp).await;
    assert!(custom_updated.is_taxable);

    // 3. Negative `unit_price` rejected with 400 on POST and PATCH.
    let neg_post = test::call_service(
        &app,
        request(
            Method::POST,
            &format!("/api/v1/listings/{listing_a}/addons"),
            Some(&serde_json::json!({
                "name": "Invalid Price",
                "pricing_unit": "per_stay",
                "unit_price": "-1.00"
            })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(neg_post.status(), StatusCode::BAD_REQUEST);

    let neg_patch = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", custom_addon.id),
            Some(&serde_json::json!({ "unit_price": "-0.01" })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(neg_patch.status(), StatusCode::BAD_REQUEST);

    // 4. `QuoteOnRequest` unit switching validation & nullability.
    let bad_quote_patch = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", custom_addon.id),
            Some(&serde_json::json!({
                "pricing_unit": "quote_on_request",
                "unit_price": "25.00"
            })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(bad_quote_patch.status(), StatusCode::BAD_REQUEST);

    let to_quote_patch = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", custom_addon.id),
            Some(&serde_json::json!({ "pricing_unit": "quote_on_request" })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(to_quote_patch.status(), StatusCode::OK);
    let quoted_addon: ListingAddonDto = test::read_body_json(to_quote_patch).await;
    assert_eq!(quoted_addon.pricing_unit, AddonPricingUnit::QuoteOnRequest);
    assert_eq!(quoted_addon.unit_price, None);

    let missing_price_patch = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", custom_addon.id),
            Some(&serde_json::json!({ "pricing_unit": "per_night" })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(missing_price_patch.status(), StatusCode::BAD_REQUEST);

    let back_to_fixed_patch = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", custom_addon.id),
            Some(&serde_json::json!({
                "pricing_unit": "per_night",
                "unit_price": "45.00"
            })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(back_to_fixed_patch.status(), StatusCode::OK);
    let fixed_again: ListingAddonDto = test::read_body_json(back_to_fixed_patch).await;
    assert_eq!(fixed_again.pricing_unit, AddonPricingUnit::PerNight);
    assert_eq!(fixed_again.unit_price, Some(dec!(45.00)));

    // 5. Cross-listing IDOR checks on PATCH:
    //    - Same owner targeting `listing_b` with `listing_a`'s addon_id -> 404
    //    - `other_host` targeting `listing_a` with `listing_a`'s addon_id -> 403
    //    - `owner` targeting `listing_other` with `listing_a`'s addon_id -> 403
    let cross_same_owner = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_b}/addons/{}", transfer_addon.id),
            Some(&serde_json::json!({ "name": "Cross-listing hijack" })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(cross_same_owner.status(), StatusCode::NOT_FOUND);

    let cross_non_owner = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", transfer_addon.id),
            Some(&serde_json::json!({ "name": "Other host hijack" })),
            Some(bearer(other_host)),
        ),
    )
    .await;
    assert_eq!(cross_non_owner.status(), StatusCode::FORBIDDEN);

    let cross_other_listing = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!(
                "/api/v1/listings/{listing_other}/addons/{}",
                transfer_addon.id
            ),
            Some(&serde_json::json!({ "name": "Wrong listing" })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(cross_other_listing.status(), StatusCode::FORBIDDEN);

    // 6. Deactivate `custom_addon`, then verify GET /addons visibility & listing detail hydration.
    let deactivate_resp = test::call_service(
        &app,
        request(
            Method::PATCH,
            &format!("/api/v1/listings/{listing_a}/addons/{}", custom_addon.id),
            Some(&serde_json::json!({ "is_active": false })),
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(deactivate_resp.status(), StatusCode::OK);

    // Public caller (even with `?include_inactive=true`) receives active add-ons only.
    let public_addons_resp = test::call_service(
        &app,
        request(
            Method::GET,
            &format!("/api/v1/listings/{listing_a}/addons?include_inactive=true"),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(public_addons_resp.status(), StatusCode::OK);
    let public_addons: Vec<ListingAddonDto> = test::read_body_json(public_addons_resp).await;
    assert_eq!(public_addons.len(), 1);
    assert_eq!(public_addons[0].id, transfer_addon.id);

    // Non-owner authenticated caller with `?include_inactive=true` also receives active add-ons only.
    let other_addons_resp = test::call_service(
        &app,
        request(
            Method::GET,
            &format!("/api/v1/listings/{listing_a}/addons?include_inactive=true"),
            None,
            Some(bearer(other_host)),
        ),
    )
    .await;
    assert_eq!(other_addons_resp.status(), StatusCode::OK);
    let other_addons: Vec<ListingAddonDto> = test::read_body_json(other_addons_resp).await;
    assert_eq!(other_addons.len(), 1);

    // Listing manager (owner or admin) with `?include_inactive=true` receives all add-ons.
    for manager in [owner, admin] {
        let mgr_resp = test::call_service(
            &app,
            request(
                Method::GET,
                &format!("/api/v1/listings/{listing_a}/addons?include_inactive=true"),
                None,
                Some(bearer(manager)),
            ),
        )
        .await;
        assert_eq!(mgr_resp.status(), StatusCode::OK);
        let mgr_addons: Vec<ListingAddonDto> = test::read_body_json(mgr_resp).await;
        assert_eq!(mgr_addons.len(), 2);
    }

    // Listing detail response (`GET /api/v1/listings/{id}`) hydrates active add-ons only.
    let detail_resp = test::call_service(
        &app,
        request(
            Method::GET,
            &format!("/api/v1/listings/{listing_a}"),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail: ListingDetails = test::read_body_json(detail_resp).await;
    assert_eq!(detail.addons.len(), 1);
    assert_eq!(detail.addons[0].id, transfer_addon.id);
    assert_eq!(detail.addons[0].unit_price, Some(dec!(155.00)));

    // 7. Inactive / deleted / missing listing returns 404 to public callers on GET /addons,
    //    while managers can still inspect an inactive (non-deleted) listing's add-ons.
    sqlx::query("UPDATE listing SET is_active = FALSE WHERE id = $1")
        .bind(listing_a)
        .execute(&pool)
        .await
        .expect("deactivate listing");

    let public_inactive = test::call_service(
        &app,
        request(
            Method::GET,
            &format!("/api/v1/listings/{listing_a}/addons"),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(public_inactive.status(), StatusCode::NOT_FOUND);

    let owner_inactive = test::call_service(
        &app,
        request(
            Method::GET,
            &format!("/api/v1/listings/{listing_a}/addons?include_inactive=true"),
            None,
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(owner_inactive.status(), StatusCode::OK);

    sqlx::query("UPDATE listing SET deleted_at = NOW() WHERE id = $1")
        .bind(listing_a)
        .execute(&pool)
        .await
        .expect("soft delete listing");

    let deleted_resp = test::call_service(
        &app,
        request(
            Method::GET,
            &format!("/api/v1/listings/{listing_a}/addons?include_inactive=true"),
            None,
            Some(bearer(owner)),
        ),
    )
    .await;
    assert_eq!(deleted_resp.status(), StatusCode::NOT_FOUND);

    let missing_resp = test::call_service(
        &app,
        request(
            Method::GET,
            &format!("/api/v1/listings/{}/addons", Uuid::now_v7()),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);
}
