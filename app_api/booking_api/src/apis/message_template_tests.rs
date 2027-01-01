//! Integration tests for per-host pre-arrival message template endpoints (#134).

use super::authz_tests::{listing, settings, tax_settings, user};
use super::request_api_tests::bearer;
use super::stay_pricing_pin_tests::test_db;
use actix_web::{App, test, web};
use common::message_template::{MAX_TEMPLATES_PER_HOST, MessageTemplateResponse};
use db_core::models::UserRole;
use uuid::Uuid;

macro_rules! app {
    ($pool:expr) => {
        test::init_service(
            App::new()
                .app_data(web::Data::new($pool.clone()))
                .app_data(web::Data::new(settings()))
                .app_data(web::Data::new(tax_settings()))
                .configure(crate::apis::configure_routes),
        )
        .await
    };
}

#[tokio::test]
async fn message_template_crud_and_validation_and_quota() -> Result<(), Box<dyn std::error::Error>>
{
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let app = app!(pool);

    // P0: Create template
    let create_req = test::TestRequest::post()
        .uri("/api/v1/message-templates")
        .insert_header(bearer(host))
        .set_json(serde_json::json!({
            "title": "  Check-in directions  ",
            "body": "Hi {{guest_name}},\nGate code: 4455"
        }))
        .to_request();
    let create_resp = test::call_service(&app, create_req).await;
    assert_eq!(create_resp.status(), 201);
    let created: MessageTemplateResponse = test::read_body_json(create_resp).await;
    assert_eq!(created.owner_user_id, host);
    assert_eq!(created.title, "Check-in directions");
    assert_eq!(created.body, "Hi {{guest_name}},\nGate code: 4455");

    // P0: List own templates
    let list_resp = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/message-templates")
            .insert_header(bearer(host))
            .to_request(),
    )
    .await;
    assert_eq!(list_resp.status(), 200);
    let listed: Vec<MessageTemplateResponse> = test::read_body_json(list_resp).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created.id);

    // P0: Update own template
    let update_resp = test::call_service(
        &app,
        test::TestRequest::put()
            .uri(&format!("/api/v1/message-templates/{}", created.id))
            .insert_header(bearer(host))
            .set_json(serde_json::json!({
                "title": "Updated check-in",
                "body": "Gate code: 9999"
            }))
            .to_request(),
    )
    .await;
    assert_eq!(update_resp.status(), 200);
    let updated: MessageTemplateResponse = test::read_body_json(update_resp).await;
    assert_eq!(updated.title, "Updated check-in");
    assert_eq!(updated.body, "Gate code: 9999");

    // P0 Empty/Invalid Input -> 400
    for bad in [
        serde_json::json!({ "title": "   ", "body": "ok" }),
        serde_json::json!({ "title": "ok", "body": "   \n  " }),
        serde_json::json!({ "title": "Bad\nline", "body": "ok" }),
        serde_json::json!({ "title": "a".repeat(101), "body": "ok" }),
        serde_json::json!({ "title": "ok", "body": "b".repeat(2001) }),
    ] {
        let resp = test::call_service(
            &app,
            test::TestRequest::post()
                .uri("/api/v1/message-templates")
                .insert_header(bearer(host))
                .set_json(bad)
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), 400);
    }

    // P0 Quota check: fill remaining slots up to MAX_TEMPLATES_PER_HOST, then 51st fails with 400
    for idx in 1..MAX_TEMPLATES_PER_HOST {
        db_core::message_template::create(
            &pool,
            Uuid::new_v4(),
            host,
            &format!("Template {idx:02}"),
            "Body",
        )
        .await?;
    }
    let over_quota = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/api/v1/message-templates")
            .insert_header(bearer(host))
            .set_json(serde_json::json!({ "title": "51st", "body": "Overflow" }))
            .to_request(),
    )
    .await;
    assert_eq!(over_quota.status(), 400);

    // P0: Delete own template -> 204, second delete -> 404
    let del_resp = test::call_service(
        &app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/message-templates/{}", created.id))
            .insert_header(bearer(host))
            .to_request(),
    )
    .await;
    assert_eq!(del_resp.status(), 204);

    let del_again = test::call_service(
        &app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/message-templates/{}", created.id))
            .insert_header(bearer(host))
            .to_request(),
    )
    .await;
    assert_eq!(del_again.status(), 404);
    Ok(())
}

#[tokio::test]
async fn message_template_authz_idor_and_admin_listing_scoping()
-> Result<(), Box<dyn std::error::Error>> {
    let test_db = test_db();
    let pool = test_db.get_pool().await;
    let host_a = user(&pool, UserRole::Host).await;
    let host_b = user(&pool, UserRole::Host).await;
    let admin = user(&pool, UserRole::Admin).await;
    let booker = user(&pool, UserRole::Booker).await;
    let staff = user(&pool, UserRole::Staff).await;

    let host_a_listing = listing(&pool, host_a).await;
    db_core::user::create_host_profile(
        &pool,
        admin,
        &db_core::models::NewHostProfile {
            description: None,
            verified_status: Some("verified".to_string()),
            payout_details: None,
        },
    )
    .await?;
    let admin_listing = listing(&pool, admin).await;

    let tpl_a = db_core::message_template::create(
        &pool,
        Uuid::new_v4(),
        host_a,
        "Host A Welcome",
        "Welcome from A",
    )
    .await?;
    let tpl_b = db_core::message_template::create(
        &pool,
        Uuid::new_v4(),
        host_b,
        "Host B Welcome",
        "Welcome from B",
    )
    .await?;
    let tpl_admin = db_core::message_template::create(
        &pool,
        Uuid::new_v4(),
        admin,
        "Admin Standard",
        "Admin check-in",
    )
    .await?;

    let app = app!(pool);

    // P1: Unauthenticated -> 401
    let unauth = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/message-templates")
            .to_request(),
    )
    .await;
    assert_eq!(unauth.status(), 401);

    // P1: Booker & Staff -> 403
    for role_user in [booker, staff] {
        assert_eq!(
            test::call_service(
                &app,
                test::TestRequest::get()
                    .uri("/api/v1/message-templates")
                    .insert_header(bearer(role_user))
                    .to_request(),
            )
            .await
            .status(),
            403
        );
        assert_eq!(
            test::call_service(
                &app,
                test::TestRequest::post()
                    .uri("/api/v1/message-templates")
                    .insert_header(bearer(role_user))
                    .set_json(serde_json::json!({ "title": "Nope", "body": "Nope" }))
                    .to_request(),
            )
            .await
            .status(),
            403
        );
    }

    // P1 IDOR: Host B cannot PUT or DELETE Host A's template -> 404
    assert_eq!(
        test::call_service(
            &app,
            test::TestRequest::put()
                .uri(&format!("/api/v1/message-templates/{}", tpl_a.id))
                .insert_header(bearer(host_b))
                .set_json(serde_json::json!({ "title": "Hijack", "body": "Hijack" }))
                .to_request(),
        )
        .await
        .status(),
        404
    );
    assert_eq!(
        test::call_service(
            &app,
            test::TestRequest::delete()
                .uri(&format!("/api/v1/message-templates/{}", tpl_a.id))
                .insert_header(bearer(host_b))
                .to_request(),
        )
        .await
        .status(),
        404
    );

    // P1 IDOR: Host B passing Host A's ?listing_id= still receives only Host B's templates
    let host_b_probe = test::call_service(
        &app,
        test::TestRequest::get()
            .uri(&format!(
                "/api/v1/message-templates?listing_id={host_a_listing}"
            ))
            .insert_header(bearer(host_b))
            .to_request(),
    )
    .await;
    assert_eq!(host_b_probe.status(), 200);
    let host_b_items: Vec<MessageTemplateResponse> = test::read_body_json(host_b_probe).await;
    assert_eq!(host_b_items.len(), 1);
    assert_eq!(host_b_items[0].id, tpl_b.id);

    // P1 Admin scoping: ?listing_id=<host_a_listing> returns Admin's + Host A's templates
    let admin_scoped = test::call_service(
        &app,
        test::TestRequest::get()
            .uri(&format!(
                "/api/v1/message-templates?listing_id={host_a_listing}"
            ))
            .insert_header(bearer(admin))
            .to_request(),
    )
    .await;
    assert_eq!(admin_scoped.status(), 200);
    let admin_items: Vec<MessageTemplateResponse> = test::read_body_json(admin_scoped).await;
    let ids: Vec<Uuid> = admin_items.iter().map(|t| t.id).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&tpl_admin.id));
    assert!(ids.contains(&tpl_a.id));

    // Admin owning the listing gets deduplicated templates (no duplicates)
    let admin_own_listing = test::call_service(
        &app,
        test::TestRequest::get()
            .uri(&format!(
                "/api/v1/message-templates?listing_id={admin_listing}"
            ))
            .insert_header(bearer(admin))
            .to_request(),
    )
    .await;
    assert_eq!(admin_own_listing.status(), 200);
    let admin_own_items: Vec<MessageTemplateResponse> =
        test::read_body_json(admin_own_listing).await;
    assert_eq!(admin_own_items.len(), 1);
    assert_eq!(admin_own_items[0].id, tpl_admin.id);

    // Admin cannot mutate Host A's template -> 404
    assert_eq!(
        test::call_service(
            &app,
            test::TestRequest::put()
                .uri(&format!("/api/v1/message-templates/{}", tpl_a.id))
                .insert_header(bearer(admin))
                .set_json(serde_json::json!({ "title": "Edit", "body": "Edit" }))
                .to_request(),
        )
        .await
        .status(),
        404
    );
    assert_eq!(
        test::call_service(
            &app,
            test::TestRequest::delete()
                .uri(&format!("/api/v1/message-templates/{}", tpl_a.id))
                .insert_header(bearer(admin))
                .to_request(),
        )
        .await
        .status(),
        404
    );

    // P1 Error handling: Admin ?listing_id=<unknown> -> 404, malformed UUID -> 400
    assert_eq!(
        test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!(
                    "/api/v1/message-templates?listing_id={}",
                    Uuid::new_v4()
                ))
                .insert_header(bearer(admin))
                .to_request(),
        )
        .await
        .status(),
        404
    );
    assert_eq!(
        test::call_service(
            &app,
            test::TestRequest::get()
                .uri("/api/v1/message-templates?listing_id=not-a-uuid")
                .insert_header(bearer(admin))
                .to_request(),
        )
        .await
        .status(),
        400
    );

    Ok(())
}
