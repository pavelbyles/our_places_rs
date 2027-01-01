//! Characterization tests (#146, plan T0): the exact figures the two repricing
//! paths produce before they move onto `price_before_promo` (spec D10).
//!
//! These pin today's behaviour of `booking_updates::reprice` (staff edits) and
//! `reservation_changes::compute_reservation_change_quote` (change quotes).
//! They must keep passing, unchanged, after T12 and T13.

use super::authz_tests::{listing, settings, tax_settings, user};
use super::promo_hold_tests::code;
use super::request_api_tests::bearer;
use super::stay_pricing_pin_tests::test_db;
use actix_web::{App, test, web};
use db_core::models::UserRole;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use sqlx::PgPool;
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

/// The parties and listing of one scenario.
pub(super) struct Scene {
    pub(super) pool: PgPool,
    _db: sqlx_db_tester::TestPg,
    pub(super) guest: Uuid,
    pub(super) admin: Uuid,
    pub(super) villa: Uuid,
}

/// A 200/night USD villa: cleaning 50, weekly 10%, monthly 20%, 2 guests
/// included, 25 per extra guest per night, up to 4 guests.
pub(super) async fn scene() -> Scene {
    let db = test_db();
    let pool = db.get_pool().await;
    let host = user(&pool, UserRole::Host).await;
    let guest = user(&pool, UserRole::Booker).await;
    let admin = user(&pool, UserRole::Admin).await;
    let villa = listing(&pool, host).await;
    sqlx::query(
        "UPDATE listing SET cleaning_fee = 50, weekly_discount_percentage = 10,
             monthly_discount_percentage = 20, guests_included = 2, extra_guest_fee = 25,
             max_guests = 4
         WHERE id = $1",
    )
    .bind(villa)
    .execute(&pool)
    .await
    .expect("price villa");
    Scene {
        pool,
        _db: db,
        guest,
        admin,
        villa,
    }
}

/// USD→EUR at 0.9 (and the reverse and JMD legs payout and documents need).
async fn seed_eur(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO currency_exchange_rates (base_currency, target_currency, rate, effective_at)
         VALUES ('USD', 'EUR', 0.900000, NOW() - INTERVAL '1 hour'),
                ('EUR', 'USD', 1.111111, NOW() - INTERVAL '1 hour'),
                ('EUR', 'JMD', 177.777778, NOW() - INTERVAL '1 hour'),
                ('USD', 'JMD', 160.000000, NOW() - INTERVAL '1 hour')
         ON CONFLICT (base_currency, target_currency, effective_at) DO NOTHING",
    )
    .execute(pool)
    .await
    .expect("seed EUR rate");
}

/// A JSON decimal, whether serialized as a string or a number.
pub(super) fn amount(v: &serde_json::Value) -> Decimal {
    v.as_str()
        .map_or_else(|| v.to_string(), str::to_string)
        .parse()
        .unwrap_or_else(|_| panic!("not a decimal: {v}"))
}

/// What a hold looks like.
pub(super) struct Hold<'a> {
    pub(super) check_in: &'a str,
    pub(super) check_out: &'a str,
    pub(super) adults: u32,
    pub(super) currency: &'a str,
    pub(super) promo: Option<&'a str>,
}

/// Places a hold as the guest and confirms it as the admin; returns its id.
pub(super) async fn confirmed_booking<S>(app: &S, s: &Scene, hold: Hold<'_>) -> String
where
    S: actix_web::dev::Service<
            actix_http::Request,
            Response = actix_web::dev::ServiceResponse,
            Error = actix_web::Error,
        >,
{
    let mut body = serde_json::json!({
        "guest_id": s.guest,
        "listing_id": s.villa,
        "check_in": hold.check_in,
        "check_out": hold.check_out,
        "num_adults": hold.adults,
        "num_children": 0,
        "num_infants": 0,
        "num_pets": 0,
        "is_business_trip": false,
        "currency": hold.currency,
        "agreed_cancellation_policy": "Flexible",
    });
    if let Some(promo) = hold.promo {
        body["promo_code"] = serde_json::json!(promo);
    }
    let resp = test::call_service(
        app,
        test::TestRequest::post()
            .uri("/api/v1/bookings")
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(s.guest))
            .set_json(body)
            .to_request(),
    )
    .await;
    let status = resp.status();
    let held: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(status, 201, "hold failed: {held}");
    let id = held["id"].as_str().expect("booking id").to_string();

    let resp = test::call_service(
        app,
        test::TestRequest::patch()
            .uri(&format!("/api/v1/bookings/{id}"))
            .insert_header(("Accept", "application/json"))
            .insert_header(bearer(s.admin))
            .set_json(serde_json::json!({ "status": "confirmed" }))
            .to_request(),
    )
    .await;
    let status = resp.status();
    let confirmed: serde_json::Value = test::read_body_json(resp).await;
    assert_eq!(status, 200, "confirm failed: {confirmed}");
    id
}

/// Pricing columns read straight from the database.
#[derive(Debug, PartialEq)]
struct Stored {
    sub_total: Decimal,
    discount: Option<Decimal>,
    promo_stay: Decimal,
    tax: Option<Decimal>,
    platform: Decimal,
    total: Decimal,
    has_promo: bool,
}

async fn stored(pool: &PgPool, id: &str) -> Stored {
    let id: Uuid = id.parse().expect("uuid");
    let row: (
        Decimal,
        Option<Decimal>,
        Decimal,
        Option<Decimal>,
        Decimal,
        Decimal,
        bool,
    ) = sqlx::query_as(
        "SELECT sub_total_price, discount_value, promo_stay_discount, tax_value,
                platform_fee, total_price, promo_code_id IS NOT NULL
         FROM booking WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("read booking");
    Stored {
        sub_total: row.0,
        discount: row.1,
        promo_stay: row.2,
        tax: row.3,
        platform: row.4,
        total: row.5,
        has_promo: row.6,
    }
}

mod staff_edit {
    //! `PATCH /api/v1/bookings/{id}` as an admin, through `reprice`.

    use super::*;

    async fn edit<S>(app: &S, s: &Scene, id: &str, body: serde_json::Value)
    where
        S: actix_web::dev::Service<
                actix_http::Request,
                Response = actix_web::dev::ServiceResponse,
                Error = actix_web::Error,
            >,
    {
        let resp = test::call_service(
            app,
            test::TestRequest::patch()
                .uri(&format!("/api/v1/bookings/{id}"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(s.admin))
                .set_json(body)
                .to_request(),
        )
        .await;
        let status = resp.status();
        let out: serde_json::Value = test::read_body_json(resp).await;
        assert_eq!(status, 200, "edit failed: {out}");
    }

    #[tokio::test]
    async fn extending_past_a_week_applies_the_weekly_discount() {
        let s = scene().await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            adults: 2,
            currency: "USD",
            promo: None,
        };
        let id = confirmed_booking(&app, &s, hold).await;
        edit(
            &app,
            &s,
            &id,
            serde_json::json!({ "date_to": "2030-08-09" }),
        )
        .await;

        // 8 × 200 = 1600; weekly 160; (1440 + 50) × 15% = 223.50; 5% × 1440 = 72.
        assert_eq!(
            stored(&s.pool, &id).await,
            Stored {
                sub_total: dec!(1600.00),
                discount: Some(dec!(160.00)),
                promo_stay: dec!(0.00),
                tax: Some(dec!(223.50)),
                platform: dec!(72.00),
                total: dec!(1785.50),
                has_promo: false,
            }
        );
    }

    #[tokio::test]
    async fn adding_guests_adds_extra_guest_fees() {
        let s = scene().await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            adults: 2,
            currency: "USD",
            promo: None,
        };
        let id = confirmed_booking(&app, &s, hold).await;
        edit(&app, &s, &id, serde_json::json!({ "number_of_persons": 4 })).await;

        // 600 + 2 extra × 25 × 3 = 750; (750 + 50) × 15% = 120; 5% × 750 = 37.50.
        assert_eq!(
            stored(&s.pool, &id).await,
            Stored {
                sub_total: dec!(750.00),
                discount: None,
                promo_stay: dec!(0.00),
                tax: Some(dec!(120.00)),
                platform: dec!(37.50),
                total: dec!(957.50),
                has_promo: false,
            }
        );
    }

    #[tokio::test]
    async fn shortening_below_a_week_clears_the_weekly_discount() {
        let s = scene().await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-09",
            adults: 2,
            currency: "USD",
            promo: None,
        };
        let id = confirmed_booking(&app, &s, hold).await;
        edit(
            &app,
            &s,
            &id,
            serde_json::json!({ "date_to": "2030-08-04" }),
        )
        .await;

        assert_eq!(
            stored(&s.pool, &id).await,
            Stored {
                sub_total: dec!(600.00),
                discount: None,
                promo_stay: dec!(0.00),
                tax: Some(dec!(97.50)),
                platform: dec!(30.00),
                total: dec!(777.50),
                has_promo: false,
            }
        );
    }

    #[tokio::test]
    async fn a_promo_is_kept_on_the_new_subtotal() {
        let s = scene().await;
        code(&s.pool, s.admin, "KEEP10").await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            adults: 2,
            currency: "USD",
            promo: Some("KEEP10"),
        };
        let id = confirmed_booking(&app, &s, hold).await;
        edit(
            &app,
            &s,
            &id,
            serde_json::json!({ "date_to": "2030-08-09" }),
        )
        .await;

        // A = 1440; promo 144; A' = 1296; (1296 + 50) × 15% = 201.90; 5% = 64.80.
        assert_eq!(
            stored(&s.pool, &id).await,
            Stored {
                sub_total: dec!(1600.00),
                discount: Some(dec!(160.00)),
                promo_stay: dec!(144.00),
                tax: Some(dec!(201.90)),
                platform: dec!(64.80),
                total: dec!(1612.70),
                has_promo: true,
            }
        );
    }

    #[tokio::test]
    async fn a_promo_whose_minimum_fails_is_dropped() {
        let s = scene().await;
        let promo = code(&s.pool, s.admin, "LONG10").await;
        sqlx::query("UPDATE promo_code SET min_nights = 5 WHERE id = $1")
            .bind(promo)
            .execute(&s.pool)
            .await
            .expect("set min nights");
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-09",
            adults: 2,
            currency: "USD",
            promo: Some("LONG10"),
        };
        let id = confirmed_booking(&app, &s, hold).await;
        edit(
            &app,
            &s,
            &id,
            serde_json::json!({ "date_to": "2030-08-04" }),
        )
        .await;

        assert_eq!(
            stored(&s.pool, &id).await,
            Stored {
                sub_total: dec!(600.00),
                discount: None,
                promo_stay: dec!(0.00),
                tax: Some(dec!(97.50)),
                platform: dec!(30.00),
                total: dec!(777.50),
                has_promo: false,
            }
        );
    }

    #[tokio::test]
    async fn a_non_usd_booking_reprices_at_its_locked_rate() {
        let s = scene().await;
        seed_eur(&s.pool).await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            adults: 2,
            currency: "EUR",
            promo: None,
        };
        let id = confirmed_booking(&app, &s, hold).await;
        edit(
            &app,
            &s,
            &id,
            serde_json::json!({ "date_to": "2030-08-09" }),
        )
        .await;

        // 8 × 180 = 1440; weekly 144; (1296 + 45) × 15% = 201.15; 5% × 1296 = 64.80.
        assert_eq!(
            stored(&s.pool, &id).await,
            Stored {
                sub_total: dec!(1440.00),
                discount: Some(dec!(144.00)),
                promo_stay: dec!(0.00),
                tax: Some(dec!(201.15)),
                platform: dec!(64.80),
                total: dec!(1606.95),
                has_promo: false,
            }
        );
    }
}

mod change_quote {
    //! `POST /api/v1/bookings/{id}/change-quote` as the guest.

    use super::*;

    async fn quote<S>(app: &S, s: &Scene, id: &str, body: serde_json::Value) -> serde_json::Value
    where
        S: actix_web::dev::Service<
                actix_http::Request,
                Response = actix_web::dev::ServiceResponse,
                Error = actix_web::Error,
            >,
    {
        let resp = test::call_service(
            app,
            test::TestRequest::post()
                .uri(&format!("/api/v1/bookings/{id}/change-quote"))
                .insert_header(("Accept", "application/json"))
                .insert_header(bearer(s.guest))
                .set_json(body)
                .to_request(),
        )
        .await;
        let status = resp.status();
        let out: serde_json::Value = test::read_body_json(resp).await;
        assert_eq!(status, 200, "quote failed: {out}");
        out
    }

    /// The figures every case pins.
    fn figures(q: &serde_json::Value) -> [Decimal; 6] {
        let snap = &q["pricing_snapshot"];
        [
            amount(&q["proposed_total_price"]),
            amount(&q["proposed_net_payout"]),
            amount(&snap["sub_total_price"]),
            snap["discount_value"]
                .as_null()
                .map_or_else(|| amount(&snap["discount_value"]), |()| Decimal::ZERO),
            amount(&snap["promo_stay_discount"]),
            amount(&snap["discounted_subtotal"]),
        ]
    }

    #[tokio::test]
    async fn extending_past_a_week() {
        let s = scene().await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            adults: 2,
            currency: "USD",
            promo: None,
        };
        let id = confirmed_booking(&app, &s, hold).await;
        let q = quote(
            &app,
            &s,
            &id,
            serde_json::json!({ "date_to": "2030-08-09" }),
        )
        .await;

        // Host gross (1440 + 50) × 1 = 1490; 10% commission → 1341.
        assert_eq!(
            figures(&q),
            [
                dec!(1785.50),
                dec!(1341.00),
                dec!(1600.00),
                dec!(160.00),
                dec!(0.00),
                dec!(1440.00)
            ]
        );
    }

    #[tokio::test]
    async fn adding_guests() {
        let s = scene().await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            adults: 2,
            currency: "USD",
            promo: None,
        };
        let id = confirmed_booking(&app, &s, hold).await;
        let q = quote(&app, &s, &id, serde_json::json!({ "num_adults": 4 })).await;

        // Host gross 750 + 50 = 800; net 720.
        assert_eq!(
            figures(&q),
            [
                dec!(957.50),
                dec!(720.00),
                dec!(750.00),
                dec!(0),
                dec!(0.00),
                dec!(750.00)
            ]
        );
    }

    #[tokio::test]
    async fn keeping_a_promo() {
        let s = scene().await;
        code(&s.pool, s.admin, "KEEP10").await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            adults: 2,
            currency: "USD",
            promo: Some("KEEP10"),
        };
        let id = confirmed_booking(&app, &s, hold).await;
        let q = quote(
            &app,
            &s,
            &id,
            serde_json::json!({ "date_to": "2030-08-09" }),
        )
        .await;

        // Host gross 1296 + 50 = 1346; net 1211.40.
        assert_eq!(
            figures(&q),
            [
                dec!(1612.70),
                dec!(1211.40),
                dec!(1600.00),
                dec!(160.00),
                dec!(144.00),
                dec!(1296.00)
            ]
        );
    }

    #[tokio::test]
    async fn a_non_usd_booking() {
        let s = scene().await;
        seed_eur(&s.pool).await;
        let app = app!(s.pool);
        let hold = Hold {
            check_in: "2030-08-01",
            check_out: "2030-08-04",
            adults: 2,
            currency: "EUR",
            promo: None,
        };
        let id = confirmed_booking(&app, &s, hold).await;
        let q = quote(
            &app,
            &s,
            &id,
            serde_json::json!({ "date_to": "2030-08-09" }),
        )
        .await;

        let [total, _, sub_total, discount, promo, net_stay] = figures(&q);
        assert_eq!(
            [total, sub_total, discount, promo, net_stay],
            [
                dec!(1606.95),
                dec!(1440.00),
                dec!(144.00),
                dec!(0.00),
                dec!(1296.00)
            ]
        );
    }
}
