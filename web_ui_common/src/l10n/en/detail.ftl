# Listing detail (guest page and admin preview).
detail_cta_reserve = Reserve
detail_cta_request = Request to book
detail_cta_instant_note = Your dates are held while you complete checkout.
detail_cta_request_note = The host approves each stay. You're not charged until you confirm.
detail_cta_both_note = Book now, or send the host a request at checkout.
detail_rate_not_set = Rate not set
detail_choose_dates = Choose check-in and check-out dates to see the total.
detail_ask_question = Ask a question
detail_preview_disabled = Booking and enquiries are disabled in preview mode.
detail_fact_guests = { $count ->
    [one] Up to 1 guest
   *[other] Up to { $count } guests
}
detail_fact_bedrooms = { $count ->
    [one] 1 bedroom
   *[other] { $count } bedrooms
}
detail_fact_beds = { $count ->
    [one] 1 bed
   *[other] { $count } beds
}
detail_fact_bathrooms = { $count ->
    [one] 1 bathroom
   *[other] { $count } bathrooms
}
detail_on_request = On request
detail_quote_on_request = Quote on request
addon_unit_per_stay = per stay
addon_unit_per_night = per night
addon_unit_per_guest = per guest
addon_unit_per_guest_night = per guest / night
addon_unit_per_trip = per trip
detail_addon_at_checkout = Available in { $currency } at checkout
detail_note_prompt = Note prompt:
detail_photo_alt = { $listing }, photo { $number }
detail_location_exact = Exact location shown.
detail_location_approximate = The exact address is shared after you book.
detail_map_label = Map of the listing's area
detail_location_not_mapped = Location not mapped
detail_nav_overview = Overview
detail_nav_suites = Suites
detail_nav_amenities = Amenities
detail_nav_services = Services
detail_nav_policies = Policies
detail_nav_reviews = Reviews
detail_nav_location = Location
detail_nav_photos = Photos
detail_suites_heading = { $count ->
    [one] One suite
   *[other] { $count } suites
}
detail_eyebrow = { $structure ->
    [villa] The villa
    [apartment] The apartment
    [house] The house
    [cottage] The cottage
   *[other] The { $structure }
}
detail_check_dates = Check dates
detail_currency_notice = Prices in { $code } aren't available right now, so they're shown in { $base }.
detail_about = About { $name }
detail_explore_suites = Explore suites
detail_check_availability = Check availability
detail_sleeping_arrangements = Sleeping arrangements
detail_offers = What this place offers
detail_staff_services = Staff & services
detail_looked_after = Looked after from arrival to departure
detail_included = Included with your stay
detail_concierge_addons = Concierge add-ons
detail_ask_arrange = Ask us to arrange
detail_before_you_book = Before you book
detail_house_policies = House policies
detail_guests_eyebrow = Guests
detail_what_guests_say = What guests say
detail_verified_reviews = Verified Guest Reviews
detail_guestbook_notice = From the villa guestbook. Verified reviews from bookings on Our Places will appear here as they come in.
detail_host_reply = Host reply:
detail_book_label = Book this stay
detail_host_approval = Host approval required
detail_guests_label = Guests
detail_gallery = Gallery
detail_around_house = Around the house
detail_all_photos = { $count ->
    [one] The photo
   *[other] All { $count } photos
}
detail_open_photo = Open photo { $number } of { $total }
detail_gallery_hint = { $count ->
    [one] 1 photo · select it to view it full size
   *[other] { $count } photos · select one to view it full size
}
detail_photo_gallery = Photo gallery
detail_view_photo = View photo { $number } of { $total } full size
detail_photo_viewer = Photo viewer
detail_previous_photo = Previous photo
detail_next_photo = Next photo
detail_close_viewer = Close photo viewer
detail_close = Close
detail_plan_stay = Plan your stay
detail_plan_heading = Tell us your dates and we'll take care of the rest
policy_check_in = Check-in
policy_check_out = Check-out
policy_minimum_stay = Minimum stay
policy_cancellation = Cancellation
policy_security_deposit = Security deposit
policy_house_rules = House rules
detail_on_this_page = On this page
ribbon_label = Villa at a glance
ribbon_bedrooms = Bedrooms
ribbon_bathrooms = Bathrooms
ribbon_max_guests = Max guests
hero_new_listing = New listing
hero_rating_reviews = { $count ->
    [one] { $rating } · 1 review
   *[other] { $rating } · { $count } reviews
}
hero_view_photos = { $count ->
    [one] View the photo
   *[other] View all { $count } photos
}
suite_guests = { $count ->
    [one] 1 guest
   *[other] { $count } guests
}
suite_shared_bathroom = Shared bathroom
suite_view_photo = View { $suite } photo full size
suite_view_photo_n = View { $suite } photo { $number } of { $total } full size
suite_previous_photo = Previous suite photo
suite_next_photo = Next suite photo
suite_show_all = Show all { $total } suites
detail_early_bird_lead = Book { $days }+ days ahead: { $percent }% off
detail_early_bird_deadline = Book by { $book_by }: { $percent }% off nights { $from } – { $to }
