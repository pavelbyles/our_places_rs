//! Photo names on the listing edit page: one form per photo, "Photo N"
//! placeholders, and names in the suite photo picker.

use common::models::ListingImageResponse;
use topcoat::context::Cx;
use topcoat::view::{ViewExt, view};
use uuid::Uuid;
use web_ui_admin::pages::listings::images::{
    MoveForm, NameForm, PrimaryForm, ReorderForm, parse_reorder_image_ids, photo_grid,
    photo_name_form, suite_photo_choices,
};

async fn html(v: impl topcoat::view::View, cx: &Cx) -> String {
    match v.first().await {
        Ok(handle) => handle.render(cx),
        Err(e) => panic!("render failed: {e}"),
    }
}

fn photo(name: Option<&str>) -> ListingImageResponse {
    ListingImageResponse {
        id: Uuid::now_v7(),
        url: "https://storage.googleapis.com/b/listings/x".into(),
        name: name.map(str::to_string),
        is_primary: false,
    }
}

#[tokio::test]
async fn each_photo_gets_a_name_box_with_a_photo_n_placeholder() {
    let cx = &Cx::default();
    let photos = vec![photo(Some("Ocean terrace")), photo(None)];
    let out = html(
        view! {
            photo_grid(
                listing_id: Uuid::now_v7(),
                name: "Sea Grape".to_string(),
                photos: photos,
                error: None
            )
        },
        cx,
    )
    .await;
    assert_eq!(out.matches("data-photo-name-form").count(), 2, "{out}");
    assert!(out.contains(r#"value="Ocean terrace""#), "{out}");
    assert!(out.contains(r#"placeholder="Photo 2""#), "{out}");
    assert!(out.contains(r#"maxlength="80""#), "{out}");
    assert!(
        out.contains(r#"alt="Sea Grape, photo 2""#),
        "unnamed alt falls back: {out}"
    );
    assert!(out.contains(r#"hx-trigger="change, submit""#), "{out}");
}

#[tokio::test]
async fn a_refused_name_keeps_the_text_and_says_why() {
    let cx = &Cx::default();
    let out = html(
        view! {
            photo_name_form(
                listing_id: Uuid::now_v7(),
                image_id: Uuid::now_v7(),
                index: 0,
                value: "x".repeat(81),
                error: Some("A photo name can be at most 80 characters.".to_string())
            )
        },
        cx,
    )
    .await;
    assert!(
        out.contains(r#"role="alert""#) && out.contains("at most 80 characters"),
        "{out}"
    );
    assert!(out.contains(&"x".repeat(81)), "{out}");
    assert!(out.contains(r#"aria-invalid="true""#), "{out}");
}

#[test]
fn the_suite_picker_uses_names_with_a_photo_n_fallback() {
    let mut optimized = photo(Some("Master suite"));
    optimized.url = "https://storage.googleapis.com/b/optimized/desktop/1_2.webp".into();
    let photos = vec![photo(None), optimized, photo(Some("  "))];
    let choices = suite_photo_choices(&photos);
    let labels: Vec<_> = choices.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["Photo 1", "Master suite", "Photo 3"]);
    assert_eq!(
        choices[0].thumbnail_url,
        "https://storage.googleapis.com/b/listings/x"
    );
    assert_eq!(
        choices[1].thumbnail_url,
        "https://storage.googleapis.com/b/optimized/thumbnail/1_2.webp"
    );
}

#[test]
fn the_name_form_posts_parse() {
    let id = Uuid::now_v7();
    let body = format!("image_id={id}&index=2&name=Pool+deck");
    let form: Result<NameForm, _> = serde_urlencoded::from_str(&body);
    let form = form.map_err(|e| e.to_string());
    assert_eq!(
        form.as_ref()
            .map(|f| (f.image_id, f.index, f.name.as_str())),
        Ok((id, 2, "Pool deck"))
    );
}

#[tokio::test]
async fn photo_grid_renders_dnd_move_buttons_primary_controls_and_status() {
    let cx = &Cx::default();
    let listing_id = Uuid::now_v7();
    let mut p1 = photo(Some("Pool"));
    p1.is_primary = true;
    let p2 = photo(None);
    let p3 = photo(Some("Terrace"));
    let out = html(
        view! {
            photo_grid(
                listing_id: listing_id,
                name: "Sea Grape".to_string(),
                photos: vec![p1, p2, p3],
                error: None
            )
        },
        cx,
    )
    .await;

    assert!(out.contains(r#"id="listing-photos-status""#), "{out}");
    assert!(out.contains(r#"aria-live="polite""#), "{out}");
    assert!(
        out.contains(&format!(
            r#"data-reorder-url="/admin/listings/{listing_id}/images/order""#
        )),
        "{out}"
    );
    assert_eq!(out.matches(r#"draggable="true""#).count(), 3, "{out}");
    assert_eq!(out.matches("data-photo-primary-badge").count(), 1, "{out}");
    assert_eq!(out.matches("data-photo-set-primary").count(), 2, "{out}");
    assert!(
        out.contains(r#"aria-label="Move photo 1 earlier""#),
        "{out}"
    );
    assert!(out.contains(r#"aria-label="Move photo 3 later""#), "{out}");
    // First earlier and last later buttons are disabled
    let first_earlier = out
        .split(r#"aria-label="Move photo 1 earlier""#)
        .next()
        .unwrap_or_default();
    let first_tag = first_earlier.rsplit('<').next().unwrap_or_default();
    assert!(first_tag.contains("disabled"), "first earlier: {first_tag}");

    let second_earlier = out
        .split(r#"aria-label="Move photo 2 earlier""#)
        .next()
        .unwrap_or_default();
    let second_tag = second_earlier.rsplit('<').next().unwrap_or_default();
    assert!(
        !second_tag.contains("disabled"),
        "second earlier: {second_tag}"
    );

    let last_later = out
        .split(r#"aria-label="Move photo 3 later""#)
        .next()
        .unwrap_or_default();
    let last_tag = last_later.rsplit('<').next().unwrap_or_default();
    assert!(last_tag.contains("disabled"), "last later: {last_tag}");
}

#[tokio::test]
async fn single_photo_grid_disables_both_move_buttons() {
    let cx = &Cx::default();
    let mut p1 = photo(Some("Only"));
    p1.is_primary = true;
    let out = html(
        view! {
            photo_grid(
                listing_id: Uuid::now_v7(),
                name: "Studio".to_string(),
                photos: vec![p1],
                error: None
            )
        },
        cx,
    )
    .await;

    let earlier = out
        .split(r#"aria-label="Move photo 1 earlier""#)
        .next()
        .unwrap_or_default()
        .rsplit('<')
        .next()
        .unwrap_or_default();
    let later = out
        .split(r#"aria-label="Move photo 1 later""#)
        .next()
        .unwrap_or_default()
        .rsplit('<')
        .next()
        .unwrap_or_default();
    assert!(earlier.contains("disabled"), "{earlier}");
    assert!(later.contains("disabled"), "{later}");
}

#[test]
fn reorder_primary_and_move_forms_parse_and_validate() {
    let id1 = Uuid::now_v7();
    let id2 = Uuid::now_v7();
    assert_eq!(
        parse_reorder_image_ids(&format!(" {id1} , {id2} ")),
        Ok(vec![id1, id2])
    );
    assert_eq!(parse_reorder_image_ids(""), Ok(Vec::new()));
    assert!(parse_reorder_image_ids(&format!("{id1},{id1}")).is_err());
    assert!(parse_reorder_image_ids("not-a-uuid").is_err());

    let reorder_body = format!("image_ids={id1}%2C{id2}");
    let reorder: Result<ReorderForm, _> = serde_urlencoded::from_str(&reorder_body);
    assert_eq!(
        reorder.map(|f| f.image_ids).map_err(|e| e.to_string()),
        Ok(format!("{id1},{id2}"))
    );

    let primary_body = format!("image_id={id2}");
    let primary: Result<PrimaryForm, _> = serde_urlencoded::from_str(&primary_body);
    assert_eq!(
        primary.map(|f| f.image_id).map_err(|e| e.to_string()),
        Ok(id2)
    );

    let move_body = format!("image_id={id1}&direction=-1");
    let mv: Result<MoveForm, _> = serde_urlencoded::from_str(&move_body);
    assert_eq!(
        mv.map(|f| (f.image_id, f.direction))
            .map_err(|e| e.to_string()),
        Ok((id1, -1))
    );
}
