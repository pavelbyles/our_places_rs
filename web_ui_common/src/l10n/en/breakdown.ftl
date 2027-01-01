# Price breakdown and stay refusals (spec 108 FR-12, FR-19).
bd_heading = Price Breakdown
bd_nights = { $rate } × { $count ->
    [one] { $count } night
   *[other] { $count } nights
}
bd_discount = Discount applied
bd_early_bird = Early-bird discount ({ $percent }%)
bd_promo = Promo code { $code }
bd_cleaning = Cleaning Fee
bd_addon_line = { $name } (×{ $quantity } { $unit } · { $tax })
bd_addon_taxable = GCT applies
bd_addon_tax_exempt = Tax-exempt
bd_addons_subtotal = Add-ons Subtotal
bd_tax = Jamaican GCT (15%)
bd_platform_fee = Platform Fee
bd_deposit = Refundable Damage Deposit
bd_total = Total Due
bd_pending_note = Excludes quote-on-request add-ons until your host sends a quote.
bd_unavailable = This price can't be shown right now. Please try again shortly.
bd_quote_failed = We couldn't price this stay right now. Please try again shortly.
bd_refused_minimum_stay = These dates are shorter than this property's minimum stay. Please choose more nights.
bd_refused_dates = Please choose valid dates: check-out must be after check-in, starting today or later.
bd_refused_guests = Please check the number of guests.
bd_refused_search = Please shorten your search and use only letters, numbers and punctuation.
bd_refused_generic = These dates can't be booked as chosen. Please change them and try again.
