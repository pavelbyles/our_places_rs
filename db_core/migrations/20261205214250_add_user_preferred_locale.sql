-- Guest's preferred portal language (#108). NULL until registration, the
-- language switcher, the profile page or a sign-in backfill sets it. The
-- codes match common::locale::SupportedLocale.
ALTER TABLE "user" ADD COLUMN preferred_locale TEXT NULL
    CONSTRAINT user_preferred_locale_supported
    CHECK (preferred_locale IN ('en', 'es', 'fr'));

-- History keeps whatever was saved, unconstrained, so old rows stay valid
-- if the supported set ever shrinks.
ALTER TABLE user_history ADD COLUMN preferred_locale TEXT NULL;
