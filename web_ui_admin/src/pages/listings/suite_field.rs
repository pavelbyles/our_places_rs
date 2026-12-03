//! The "Suites" fieldset of the listing studio form (spec-122 §2.3, spec-133):
//! fixed slots of name, beds, guests, bathroom, features and ordered photos
//! picked from the listing's own images. A slot with no name and no beds is ignored.

use std::collections::{BTreeMap, HashMap, HashSet};

use common::listing_details::{
    MAX_SUITE_BATH_CHARS, MAX_SUITE_BEDS_CHARS, MAX_SUITE_FEATURE_CHARS, MAX_SUITE_FEATURES,
    MAX_SUITE_GUESTS, MAX_SUITE_NAME_CHARS, MAX_SUITE_PHOTOS, MAX_SUITES, SUITES_KEY, SuiteItem,
};
use topcoat::context::Cx;
use topcoat::{
    Result,
    view::{View, component, view},
};
use uuid::Uuid;

/// Suite slots the form offers.
pub const SUITE_SLOTS: usize = MAX_SUITES;

/// Maximum byte length accepted for a comma-separated `suite_{n}_images` input.
const MAX_SUITE_IMAGES_BYTES: usize = 1024;

/// A listing photo available for selection in the suite editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuitePhoto {
    /// Photo UUID string.
    pub id: String,
    /// Display label (host-assigned name or "Photo N").
    pub label: String,
    /// Thumbnail-sized image URL for picker previews.
    pub thumbnail_url: String,
}

/// Form field name for suite `n` (from 1): `suite_2_beds`.
pub fn suite_key(n: usize, part: &str) -> String {
    format!("suite_{n}_{part}")
}

/// The form values for a listing's stored suites.
pub fn suite_fields(details: Option<&serde_json::Value>) -> BTreeMap<String, String> {
    details
        .and_then(|d| d.get(SUITES_KEY))
        .and_then(|s| serde_json::from_value::<Vec<SuiteItem>>(s.clone()).ok())
        .unwrap_or_default()
        .into_iter()
        .take(SUITE_SLOTS)
        .enumerate()
        .flat_map(|(i, s)| {
            let n = i + 1;
            let images = s
                .image_ids
                .iter()
                .map(Uuid::to_string)
                .collect::<Vec<_>>()
                .join(",");
            [
                (suite_key(n, "name"), s.name),
                (suite_key(n, "beds"), s.bed_configuration),
                (suite_key(n, "guests"), s.max_guests.to_string()),
                (suite_key(n, "bath"), s.en_suite.unwrap_or_default()),
                (suite_key(n, "features"), s.features.join(", ")),
                (suite_key(n, "images"), images),
            ]
        })
        .collect()
}

/// Parses and deduplicates ordered `suite_{n}_images` CSV tokens, enforcing
/// pre-parse byte/token limits and emitting at most one invalid-UUID error per suite.
fn parse_suite_images(n: usize, raw: &str, errors: &mut Vec<String>) -> Vec<Uuid> {
    if raw.len() > MAX_SUITE_IMAGES_BYTES {
        errors.push(format!(
            "Suite {n} can have at most {MAX_SUITE_PHOTOS} photos."
        ));
        return Vec::new();
    }
    let tokens: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if tokens.len() > MAX_SUITE_PHOTOS {
        errors.push(format!(
            "Suite {n} can have at most {MAX_SUITE_PHOTOS} photos."
        ));
        return Vec::new();
    }
    let mut seen = HashSet::with_capacity(tokens.len());
    let mut image_ids = Vec::with_capacity(tokens.len());
    let mut had_invalid = false;
    for token in tokens {
        match Uuid::parse_str(token) {
            Ok(id) if seen.insert(id) => image_ids.push(id),
            Ok(_) => {}
            Err(_) => had_invalid = true,
        }
    }
    if had_invalid {
        errors.push(format!("Choose valid photos from the list for suite {n}."));
    }
    image_ids
}

/// The suites as posted, in slot order, or the reasons they can't be saved
/// (naming the suite). Features are comma-separated.
pub fn parse_suites(
    fields: &BTreeMap<String, String>,
) -> std::result::Result<Vec<SuiteItem>, Vec<String>> {
    let get = |n: usize, part: &str| {
        fields
            .get(&suite_key(n, part))
            .map(|v| v.trim().to_string())
            .unwrap_or_default()
    };
    let chars = |s: &str| s.chars().count();
    let mut errors = Vec::new();
    let mut suites = Vec::new();
    for n in 1..=SUITE_SLOTS {
        let (name, beds) = (get(n, "name"), get(n, "beds"));
        if name.is_empty() && beds.is_empty() {
            continue;
        }
        if name.is_empty() || beds.is_empty() {
            errors.push(format!("Suite {n} needs a name and a bed setup."));
            continue;
        }
        if chars(&name) > MAX_SUITE_NAME_CHARS || chars(&beds) > MAX_SUITE_BEDS_CHARS {
            errors.push(format!(
                "Suite {n}'s name can be at most {MAX_SUITE_NAME_CHARS} characters and its bed setup {MAX_SUITE_BEDS_CHARS}."
            ));
        }
        let guests = get(n, "guests")
            .parse::<i32>()
            .ok()
            .filter(|g| (1..=MAX_SUITE_GUESTS).contains(g))
            .unwrap_or_else(|| {
                errors.push(format!(
                    "Suite {n}'s guests must be a whole number from 1 to {MAX_SUITE_GUESTS}."
                ));
                0
            });
        let features: Vec<String> = get(n, "features")
            .split(',')
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .map(str::to_string)
            .collect();
        if features.len() > MAX_SUITE_FEATURES
            || features.iter().any(|f| chars(f) > MAX_SUITE_FEATURE_CHARS)
        {
            errors.push(format!(
                "Suite {n} can have at most {MAX_SUITE_FEATURES} features of up to {MAX_SUITE_FEATURE_CHARS} characters."
            ));
        }
        let bath = get(n, "bath");
        if chars(&bath) > MAX_SUITE_BATH_CHARS {
            errors.push(format!(
                "Suite {n}'s bathroom can be at most {MAX_SUITE_BATH_CHARS} characters."
            ));
        }
        let image_ids = parse_suite_images(n, &get(n, "images"), &mut errors);
        suites.push(SuiteItem {
            name,
            bed_configuration: beds,
            max_guests: guests,
            features,
            en_suite: Some(bath).filter(|b| !b.is_empty()),
            image_ids,
        });
    }
    if errors.is_empty() {
        Ok(suites)
    } else {
        Err(errors)
    }
}

/// Resolves and deduplicates stored `suite_{n}_images` CSV tokens strictly
/// against the listing's live photos so stale/deleted IDs self-heal.
fn resolve_selected_photos<'a>(
    raw_csv: &str,
    photos_by_id: &HashMap<&'a str, &'a SuitePhoto>,
) -> Vec<SuitePhoto> {
    let mut seen = HashSet::new();
    raw_csv
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .filter_map(|id| photos_by_id.get(id).copied())
        .filter(|photo| seen.insert(photo.id.as_str()))
        .take(MAX_SUITE_PHOTOS)
        .cloned()
        .collect()
}

struct SelectedSlotPhoto {
    photo: SuitePhoto,
    is_cover: bool,
    disable_left: bool,
    disable_right: bool,
}

struct PickerOptionView {
    photo: SuitePhoto,
    pressed: &'static str,
    disabled: bool,
}

struct SuiteSlotView {
    n: usize,
    values: BTreeMap<&'static str, String>,
    selected_csv: String,
    selected_len: usize,
    selected: Vec<SelectedSlotPhoto>,
    options: Vec<PickerOptionView>,
}

/// The fieldset: suite slots in a two-column grid.
#[component]
pub async fn suite_fieldset(
    cx: &Cx,
    /// Current form values (`suite_{n}_{part}`).
    fields: BTreeMap<String, String>,
    /// The listing's photos to choose from (empty for a new listing).
    photos: Vec<SuitePhoto>,
    /// Class for field labels.
    label_class: &'static str,
    /// Class for inputs and selects.
    input_class: &'static str,
) -> Result<impl View> {
    let photos_by_id: HashMap<&str, &SuitePhoto> =
        photos.iter().map(|p| (p.id.as_str(), p)).collect();
    let no_photos = photos.is_empty();
    let slots: Vec<SuiteSlotView> = (1..=SUITE_SLOTS)
        .map(|n| {
            let values: BTreeMap<&'static str, String> =
                ["name", "beds", "guests", "bath", "features", "images"]
                    .into_iter()
                    .map(|part| {
                        (
                            part,
                            fields.get(&suite_key(n, part)).cloned().unwrap_or_default(),
                        )
                    })
                    .collect();
            let raw_selected = if no_photos {
                Vec::new()
            } else {
                let raw = values.get("images").map(String::as_str).unwrap_or_default();
                resolve_selected_photos(raw, &photos_by_id)
            };
            let selected_csv = raw_selected
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let selected_len = raw_selected.len();
            let at_cap = selected_len >= MAX_SUITE_PHOTOS;
            let selected_ids: HashSet<String> = raw_selected.iter().map(|p| p.id.clone()).collect();
            let selected = raw_selected
                .into_iter()
                .enumerate()
                .map(|(idx, photo)| SelectedSlotPhoto {
                    photo,
                    is_cover: idx == 0,
                    disable_left: idx == 0,
                    disable_right: idx + 1 == selected_len,
                })
                .collect();
            let options = if no_photos {
                Vec::new()
            } else {
                photos
                    .iter()
                    .map(|photo| {
                        let is_selected = selected_ids.contains(&photo.id);
                        PickerOptionView {
                            photo: photo.clone(),
                            pressed: if is_selected { "true" } else { "false" },
                            disabled: !is_selected && at_cap,
                        }
                    })
                    .collect()
            };
            SuiteSlotView {
                n,
                values,
                selected_csv,
                selected_len,
                selected,
                options,
            }
        })
        .collect();
    Ok(view! {
        <fieldset
            id="suites-editor"
            class="grid gap-4 rounded-xl border border-border p-6"
        >
            <legend class="px-1 text-sm font-semibold">"Suites"</legend>
            <p class="text-xs text-muted-foreground">
                "Describe each bedroom guests can book into, up to 8. Leave a suite's name and beds empty to skip it. Features are comma-separated, e.g. Ocean view, Private balcony."
                if no_photos {
                    " Save the listing and upload photos to choose photos for each suite."
                }
            </p>
            <div class="grid gap-4 md:grid-cols-2">
                for slot in slots {
                    <div
                        data-suite-slot=(slot.n.to_string())
                        class="grid content-start gap-2 rounded-lg border border-border p-4"
                    >
                        <div class="grid gap-2 sm:grid-cols-[1fr_8rem]">
                            <label class=(label_class)>
                                (format!("Suite {} name", slot.n))
                                <input
                                    id=(format!("listing-suite-{}-name", slot.n))
                                    name=(suite_key(slot.n, "name"))
                                    maxlength=(MAX_SUITE_NAME_CHARS.to_string())
                                    value=(slot.values.get("name").cloned().unwrap_or_default())
                                    class=(input_class)
                                />
                            </label>
                            <label class=(label_class)>
                                "Guests"
                                <input
                                    name=(suite_key(slot.n, "guests"))
                                    type="number"
                                    min="1"
                                    max=(MAX_SUITE_GUESTS.to_string())
                                    value=(slot
                                        .values
                                        .get("guests")
                                        .cloned()
                                        .unwrap_or_default())
                                    class=(input_class)
                                />
                            </label>
                        </div>
                        <div class="grid gap-2 sm:grid-cols-2">
                            <label class=(label_class)>
                                "Beds"
                                <input
                                    name=(suite_key(slot.n, "beds"))
                                    maxlength=(MAX_SUITE_BEDS_CHARS.to_string())
                                    placeholder="1 king"
                                    value=(slot.values.get("beds").cloned().unwrap_or_default())
                                    class=(input_class)
                                />
                            </label>
                            <label class=(label_class)>
                                "Bathroom"
                                <input
                                    name=(suite_key(slot.n, "bath"))
                                    maxlength=(MAX_SUITE_BATH_CHARS.to_string())
                                    placeholder="En-suite, soaking tub"
                                    value=(slot.values.get("bath").cloned().unwrap_or_default())
                                    class=(input_class)
                                />
                            </label>
                        </div>
                        <label class=(label_class)>
                            "Features"
                            <input
                                name=(suite_key(slot.n, "features"))
                                placeholder="Ocean view, Private balcony"
                                value=(slot
                                    .values
                                    .get("features")
                                    .cloned()
                                    .unwrap_or_default())
                                class=(input_class)
                            />
                        </label>
                        if no_photos {
                            <p class="text-xs text-muted-foreground">
                                "Upload listing photos to assign them to this suite."
                            </p>
                        } else {
                            <div
                                data-suite-photo-picker=""
                                data-max-photos=(MAX_SUITE_PHOTOS.to_string())
                                class="grid gap-2"
                            >
                                <input
                                    type="hidden"
                                    name=(suite_key(slot.n, "images"))
                                    value=(slot.selected_csv)
                                    data-suite-images-input=""
                                />
                                <div class="flex items-center justify-between gap-2">
                                    <span class=(label_class)>"Photos"</span>
                                    <span
                                        data-suite-photo-count=""
                                        class="text-xs text-muted-foreground"
                                    >
                                        (format!("{} / {MAX_SUITE_PHOTOS}", slot.selected_len))
                                    </span>
                                </div>
                                <p
                                    data-suite-selected-empty=""
                                    hidden=(slot.selected_len > 0)
                                    class="text-xs text-muted-foreground"
                                >
                                    "No photos chosen for this suite."
                                </p>
                                <ul data-suite-selected-list="" class="grid gap-1.5">
                                    for item in slot.selected {
                                        <li
                                            data-suite-selected-item=""
                                            data-photo-id=(item.photo.id.clone())
                                            class="flex items-center gap-2 rounded-md border border-border bg-card p-1.5"
                                        >
                                            <img
                                                src=(item.photo.thumbnail_url)
                                                alt=(item.photo.label.clone())
                                                loading="lazy"
                                                class="size-10 shrink-0 rounded bg-photo-placeholder object-cover"
                                            />
                                            <span class="min-w-0 flex-1 truncate text-xs">
                                                (item.photo.label.clone())
                                            </span>
                                            if item.is_cover {
                                                <span
                                                    data-suite-cover-badge=""
                                                    class="shrink-0 rounded-full bg-primary/10 px-2 py-0.5 text-[10px] font-medium text-primary"
                                                >
                                                    "Cover"
                                                </span>
                                            }
                                            <button
                                                type="button"
                                                data-suite-photo-move="-1"
                                                data-photo-id=(item.photo.id.clone())
                                                aria-label=(format!("Move {} earlier", item.photo.label))
                                                disabled=(item.disable_left)
                                                class="size-7 shrink-0 rounded border border-border text-xs disabled:opacity-40"
                                            >
                                                "←"
                                            </button>
                                            <button
                                                type="button"
                                                data-suite-photo-move="1"
                                                data-photo-id=(item.photo.id.clone())
                                                aria-label=(format!("Move {} later", item.photo.label))
                                                disabled=(item.disable_right)
                                                class="size-7 shrink-0 rounded border border-border text-xs disabled:opacity-40"
                                            >
                                                "→"
                                            </button>
                                            <button
                                                type="button"
                                                data-suite-photo-remove=""
                                                data-photo-id=(item.photo.id.clone())
                                                aria-label=(format!("Remove {}", item.photo.label))
                                                class="size-7 shrink-0 rounded border border-border text-xs text-destructive"
                                            >
                                                "×"
                                            </button>
                                        </li>
                                    }
                                </ul>
                                <details class="rounded-md border border-border p-2">
                                    <summary class="cursor-pointer text-xs font-medium">
                                        "Choose photos"
                                    </summary>
                                    <div
                                        class="mt-2 grid max-h-72 grid-cols-2 gap-2 overflow-y-auto sm:grid-cols-3"
                                    >
                                        for opt in slot.options {
                                            <button
                                                type="button"
                                                data-suite-photo-option=(opt.photo.id)
                                                data-photo-label=(opt.photo.label.clone())
                                                data-photo-thumb=(opt.photo.thumbnail_url.clone())
                                                aria-pressed=(opt.pressed)
                                                disabled=(opt.disabled)
                                                class="grid gap-1 rounded-md border border-border p-1 text-left transition hover:border-primary aria-[pressed=true]:border-primary aria-[pressed=true]:ring-2 aria-[pressed=true]:ring-primary/30 disabled:opacity-40"
                                            >
                                                <div
                                                    class="aspect-[4/3] w-full overflow-hidden rounded bg-photo-placeholder"
                                                >
                                                    <img
                                                        src=(opt.photo.thumbnail_url)
                                                        alt=(opt.photo.label.clone())
                                                        loading="lazy"
                                                        class="size-full object-cover"
                                                    />
                                                </div>
                                                <span class="truncate text-[11px]">(opt.photo.label)</span>
                                            </button>
                                        }
                                    </div>
                                </details>
                            </div>
                        }
                    </div>
                }
            </div>
        </fieldset>
    })
}
