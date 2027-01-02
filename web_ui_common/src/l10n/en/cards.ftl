# Listing and villa cards (guest portal).
card_from = from
card_per_night = per night
card_per_night_short = / night
card_view_listing = View Listing
card_price_unavailable = Price unavailable in { $currency }
card_total_unavailable = Total unavailable for these dates
card_stay_total = { $nights ->
    [one] { $amount } total for 1 night
   *[other] { $amount } total for { $nights } nights
}
card_includes_deposit = Includes taxes, fees and a { $deposit } refundable deposit
card_includes = Includes taxes and fees
card_specs = { $guests ->
    [one] 1 Guest
   *[other] { $guests } Guests
} · { $bedrooms ->
    [one] 1 Bedroom
   *[other] { $bedrooms } Bedrooms
} · { $baths ->
    [one] 1 Bath
   *[other] { $baths } Baths
}
villa_spec_bedrooms = { $count ->
    [one] Up to 1 Bedroom
   *[other] Up to { $count } Bedrooms
}
villa_spec_bathrooms = { $count ->
    [one] 1 Bathroom
   *[other] { $count } Bathrooms
}
villa_spec_guests = { $count ->
    [one] 1 Guest
   *[other] { $count } Guests
}
villa_hosted_by = Hosted by
villa_size_label = Villa size
villa_carousel_label = Villas
villa_previous = Previous villas
villa_next = Next villas
card_early_bird_badge = Early bird −{ $percent }%
