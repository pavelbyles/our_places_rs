//! Suites on the listing studio form.

use common::models::ListingResponse;
use serde_json::json;
use topcoat::context::Cx;
use topcoat::view::{ViewExt, view};
use uuid::Uuid;
use web_ui_admin::pages::listings::form::ListingFields;
use web_ui_admin::pages::listings::suite_field::{
    SuitePhoto, parse_suites, suite_fields, suite_fieldset, suite_key,
};

async fn html(v: impl topcoat::view::View, cx: &Cx) -> String {
    match v.first().await {
        Ok(handle) => handle.render(cx),
        Err(e) => panic!("render failed: {e}"),
    }
}

fn fields(suites: &[(usize, &[(&str, &str)])]) -> ListingFields {
    let mut f = ListingFields {
        name: "Sea Grape Villa".into(),
        price_per_night: "450".into(),
        ..ListingFields::blank(Uuid::now_v7())
    };
    for (n, parts) in suites {
        for (part, value) in *parts {
            f.slots.insert(suite_key(*n, part), value.to_string());
        }
    }
    f
}

fn sample_photo(id: Uuid, label: &str) -> SuitePhoto {
    SuitePhoto {
        id: id.to_string(),
        label: label.to_string(),
        thumbnail_url: format!("https://example.com/{id}.webp"),
    }
}

#[test]
fn filled_slots_save_as_suites_in_slot_order() {
    let photo1 = Uuid::now_v7();
    let photo2 = Uuid::now_v7();
    let images_csv = format!("{photo2}, {photo1}, {photo2}");
    let f = fields(&[
        (
            2,
            &[
                ("name", "Garden Room"),
                ("beds", "1 queen"),
                ("guests", "2"),
            ],
        ),
        (
            1,
            &[
                ("name", " Oceanfront Master "),
                ("beds", "1 king"),
                ("guests", "2"),
                ("bath", "En-suite, soaking tub"),
                ("features", "Ocean view,  Private balcony , "),
                ("images", images_csv.as_str()),
            ],
        ),
    ]);
    let details = f
        .validate(None, false)
        .map(|v| v.into_new())
        .map_err(|e| e.join("; "))
        .ok()
        .and_then(|r| r.listing_details)
        .unwrap_or_default();
    assert_eq!(details["suites"][0]["name"], "Oceanfront Master");
    assert_eq!(
        details["suites"][0]["features"],
        json!(["Ocean view", "Private balcony"])
    );
    assert_eq!(details["suites"][0]["image_ids"], json!([photo2, photo1]));
    assert!(details["suites"][0].get("image_id").is_none(), "{details}");
    assert_eq!(details["suites"][1]["name"], "Garden Room");
    assert!(details["suites"][1]["en_suite"].is_null(), "{details}");
}

#[test]
fn half_filled_and_bad_values_name_the_suite() {
    let too_many = (0..11)
        .map(|_| Uuid::now_v7().to_string())
        .collect::<Vec<_>>()
        .join(",");
    let errors = fields(&[
        (1, &[("name", "Master"), ("beds", ""), ("guests", "2")]),
        (3, &[("name", "Loft"), ("beds", "2 twins"), ("guests", "0")]),
        (
            4,
            &[
                ("name", "Den"),
                ("beds", "1 sofa bed"),
                ("guests", "1"),
                ("images", "not-a-photo, also-bad"),
            ],
        ),
        (
            5,
            &[
                ("name", "Penthouse"),
                ("beds", "1 king"),
                ("guests", "2"),
                ("images", too_many.as_str()),
            ],
        ),
    ])
    .validate(None, false)
    .err()
    .unwrap_or_default();
    assert!(
        errors
            .iter()
            .any(|e| e == "Suite 1 needs a name and a bed setup."),
        "{errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.starts_with("Suite 3's guests")),
        "{errors:?}"
    );
    assert_eq!(
        errors
            .iter()
            .filter(|e| *e == "Choose valid photos from the list for suite 4.")
            .count(),
        1,
        "invalid token error emitted at most once per suite: {errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e == "Suite 5 can have at most 10 photos."),
        "{errors:?}"
    );
}

#[test]
fn parse_suites_enforces_pre_parse_byte_bound() {
    let huge = "x,".repeat(600);
    let f = fields(&[(
        1,
        &[
            ("name", "Master"),
            ("beds", "1 king"),
            ("guests", "2"),
            ("images", huge.as_str()),
        ],
    )]);
    let errors = parse_suites(&f.slots).err().unwrap_or_default();
    assert_eq!(errors, ["Suite 1 can have at most 10 photos."]);
}

#[test]
fn stored_suites_fill_the_slots_including_legacy_image_id_and_clearing_removes_them() {
    let legacy_id = Uuid::now_v7();
    let p1 = Uuid::now_v7();
    let p2 = Uuid::now_v7();
    let current = json!({
        "suites": [
            { "name": "Master", "bed_configuration": "1 king", "max_guests": 2, "features": ["Ocean view", "Balcony"], "image_ids": [p2, p1] },
            { "name": "Guest", "bed_configuration": "1 queen", "max_guests": 2, "image_id": legacy_id }
        ],
        "wifi_password": "s3cret",
    });
    let slots = suite_fields(Some(&current));
    assert_eq!(
        slots.get("suite_1_features").map(String::as_str),
        Some("Ocean view, Balcony")
    );
    assert_eq!(slots.get("suite_1_guests").map(String::as_str), Some("2"));
    assert_eq!(
        slots.get("suite_1_images").map(String::as_str),
        Some(format!("{p2},{p1}").as_str())
    );
    assert_eq!(
        slots.get("suite_2_images").map(String::as_str),
        Some(legacy_id.to_string().as_str())
    );
    assert_eq!(parse_suites(&slots).map(|s| s.len()), Ok(2));

    let cleared = fields(&[])
        .validate(None, false)
        .map(|v| v.into_update(Some(&current)))
        .ok()
        .and_then(|r| r.listing_details)
        .unwrap_or_default();
    assert!(cleared.get("suites").is_none(), "{cleared}");
    assert_eq!(cleared["wifi_password"], "s3cret");
}

#[test]
fn for_clone_strips_suite_images_while_keeping_suite_text_fields() {
    let photo = Uuid::now_v7();
    let listing: ListingResponse = match serde_json::from_value(json!({
        "id": Uuid::now_v7(),
        "user_id": Uuid::now_v7(),
        "name": "Sea Grape",
        "listing_structure": "Villa",
        "country": "Jamaica",
        "price_per_night": "500",
        "is_active": true,
        "added_at": "2030-01-01T00:00:00Z",
        "max_guests": 4,
        "bedrooms": 1,
        "beds": 1,
        "full_bathrooms": 1,
        "half_bathrooms": 0,
        "slug": "sea-grape",
        "base_currency": "USD",
        "minimum_stay": 1,
        "days_between_bookings": 0,
        "guests_included": 2,
        "listing_details": {
            "suites": [{
                "name": "Master",
                "bed_configuration": "1 king",
                "max_guests": 2,
                "image_ids": [photo]
            }]
        }
    })) {
        Ok(l) => l,
        Err(e) => panic!("{e}"),
    };
    let cloned = ListingFields::for_clone(&listing);
    assert_eq!(
        cloned.slots.get("suite_1_name").map(String::as_str),
        Some("Master")
    );
    assert!(
        !cloned.slots.contains_key("suite_1_images"),
        "for_clone must strip suite_1_images"
    );
}

#[tokio::test]
async fn suite_fieldset_preserves_order_self_heals_stale_ids_and_handles_empty_photos() {
    let cx = &Cx::default();
    let p1 = Uuid::now_v7();
    let p2 = Uuid::now_v7();
    let stale = Uuid::now_v7();

    let mut form_fields = fields(&[(
        1,
        &[
            ("name", "Master"),
            ("beds", "1 king"),
            ("guests", "2"),
            ("images", &format!("{stale},{p2},{p1},{p2}")),
        ],
    )])
    .slots;

    // 1) With live photos: stale ID is stripped from both hidden CSV and strip; p2 is Cover; boundary move buttons disabled.
    let photos = vec![sample_photo(p1, "Bedroom"), sample_photo(p2, "Balcony")];
    let cloned_fields = form_fields.clone();
    let rendered = html(
        view! {
            suite_fieldset(
                fields: cloned_fields,
                photos: photos,
                label_class: "label",
                input_class: "input"
            )
        },
        cx,
    )
    .await;
    let rendered_len = rendered.len();
    let slot1_end = rendered
        .find(r#"data-suite-slot="2""#)
        .unwrap_or(rendered_len);
    let slot1 = &rendered[..slot1_end];
    assert!(
        slot1.contains(&format!(r#"name="suite_1_images" value="{p2},{p1}""#)),
        "{slot1}"
    );
    assert!(!slot1.contains(&stale.to_string()), "{slot1}");
    assert!(slot1.contains("2 / 10"), "{slot1}");
    assert_eq!(
        slot1.matches("data-suite-cover-badge").count(),
        1,
        "{slot1}"
    );
    assert_eq!(
        slot1.matches(r#"aria-pressed="true""#).count(),
        2,
        "{slot1}"
    );
    // First item move-left disabled; second item move-right disabled.
    assert!(
        slot1.contains(&format!(
            r#"data-suite-photo-move="-1" data-photo-id="{p2}" aria-label="Move Balcony earlier" disabled"#
        )),
        "{slot1}"
    );
    assert!(
        slot1.contains(&format!(
            r#"data-suite-photo-move="1" data-photo-id="{p1}" aria-label="Move Bedroom later" disabled"#
        )),
        "{slot1}"
    );

    // 2) With empty photos (new or cloned listing): suite_{n}_images inputs are omitted.
    form_fields.insert(suite_key(1, "images"), p1.to_string());
    let empty_rendered = html(
        view! {
            suite_fieldset(
                fields: form_fields,
                photos: vec![],
                label_class: "label",
                input_class: "input"
            )
        },
        cx,
    )
    .await;
    assert!(
        !empty_rendered.contains("suite_1_images")
            && !empty_rendered.contains("data-suite-photo-picker"),
        "{empty_rendered}"
    );
}
