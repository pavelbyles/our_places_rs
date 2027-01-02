# Star ratings (guest pages and admin preview).
rating_aria = Rated { $rating } out of 5
rating_count = { $count ->
    [one] (1 review)
   *[other] ({ $count } reviews)
}
rating_new = New
rating_input_stars = { $count ->
    [one] star
   *[other] stars
} for { $label }
