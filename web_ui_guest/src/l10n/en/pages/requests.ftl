# My requests (spec 108).
req_time_now = now
req_time_minutes = in { $minutes }m
req_time_hours = in { $hours }h { $minutes }m
req_time_days = { $days ->
    [one] in 1 day
   *[other] in { $days } days
}
req_notice_withdrawn = Your request was withdrawn and the dates were released.
req_status_open = Awaiting host
req_status_accepted = Accepted
req_status_quoted = Quote received
req_status_declined = Declined
req_status_expired = Expired
req_status_withdrawn = Withdrawn
req_status_cancelled = Cancelled
req_status_converted = Booked
req_decline_dates = The dates aren't available
req_decline_group = The group size isn't suitable
req_decline_length = The length of stay isn't suitable
req_decline_event = Events aren't permitted
req_decline_other = Other
req_addon_declined = Declined / omitted
req_addon_omitted = Omitted by host
req_addon_quoted = Quoted
req_addon_included = Included
req_addon_requested = Requested
req_addon_pending = Pending host review
req_addons_heading = Requested Add-on Services
req_expires = Expires { $when }
req_view = View request
req_question_card = Question: { $listing }
req_view_conversation = View conversation
req_a_property = A property
req_none = You haven't sent any requests or questions yet.
req_heading = My requests
req_host_declined = The host declined: { $reason }
req_expiry_open = The host has until { $at } ({ $left }).
req_expiry_offer = This offer is held for you until { $at } ({ $left }).
req_quote_heading = The host's quote
req_promo_dropped = Your promo code doesn't apply to a custom quote. The quoted price is final.
req_proceed = Proceed to checkout
req_accept_quote = Accept quote and pay
req_view_booking = View your booking
req_withdraw_title = Withdraw this request?
req_withdraw_body = The dates are released straight away, and the host is told.
req_withdraw_keep = Keep request
req_withdraw_confirm = Yes, withdraw
