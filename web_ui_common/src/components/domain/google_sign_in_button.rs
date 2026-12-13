//! Shared "Continue with Google" button component and localized closed OAuth UI error mapping.

use common::oauth::{
    OAUTH_ACCOUNT_NOT_ELIGIBLE, OAUTH_ADMIN_ACCOUNT_REQUIRED, OAUTH_CODE_INVALID_OR_EXPIRED,
    OAUTH_EMAIL_UNVERIFIED, OAUTH_IDENTITY_ALREADY_LINKED, OAUTH_INVALID_ID_TOKEN,
    OAUTH_LINK_TOKEN_INVALID, OAUTH_PROVIDER_ALREADY_LINKED, OAuthUiError,
};
use topcoat::context::Cx;
use topcoat::{
    Result,
    view::{Attributes, View, class, component, view},
};
use web_client::client::UserCallError;

use crate::l10n::{plain, t};

/// Maps a closed [`OAuthUiError`] to its localized human-readable banner message.
pub fn oauth_error_text(cx: &Cx, err: OAuthUiError) -> String {
    match err {
        OAuthUiError::Cancelled => plain(cx, t!(oauth_err_cancelled)),
        OAuthUiError::SessionExpired => plain(cx, t!(oauth_err_session_expired)),
        OAuthUiError::VerificationFailed => plain(cx, t!(oauth_err_verification_failed)),
        OAuthUiError::AccountNotEligible => plain(cx, t!(oauth_err_account_not_eligible)),
        OAuthUiError::LinkConfirmationFailed => plain(cx, t!(oauth_err_link_confirmation_failed)),
        OAuthUiError::AlreadyLinked => plain(cx, t!(oauth_err_already_linked)),
        OAuthUiError::ProviderUnavailable => plain(cx, t!(oauth_err_provider_unavailable)),
    }
}

/// Maps a backend [`UserCallError`] from an OAuth exchange/link call to the closed [`OAuthUiError`].
pub fn oauth_error_from_call(err: &UserCallError) -> OAuthUiError {
    match err {
        UserCallError::Api(rejection) => match rejection.code.as_str() {
            OAUTH_CODE_INVALID_OR_EXPIRED | OAUTH_INVALID_ID_TOKEN | OAUTH_EMAIL_UNVERIFIED => {
                OAuthUiError::VerificationFailed
            }
            OAUTH_ADMIN_ACCOUNT_REQUIRED | OAUTH_ACCOUNT_NOT_ELIGIBLE => {
                OAuthUiError::AccountNotEligible
            }
            OAUTH_LINK_TOKEN_INVALID | "INVALID_CREDENTIALS" => {
                OAuthUiError::LinkConfirmationFailed
            }
            OAUTH_IDENTITY_ALREADY_LINKED | OAUTH_PROVIDER_ALREADY_LINKED => {
                OAuthUiError::AlreadyLinked
            }
            _ => match rejection.status {
                401 => OAuthUiError::VerificationFailed,
                403 => OAuthUiError::AccountNotEligible,
                409 => OAuthUiError::AlreadyLinked,
                _ => OAuthUiError::ProviderUnavailable,
            },
        },
        UserCallError::Unauthorized => OAuthUiError::AccountNotEligible,
        UserCallError::TimedOut(_)
        | UserCallError::Transport(_)
        | UserCallError::Identity(_)
        | UserCallError::NotFound
        | UserCallError::Status(_) => OAuthUiError::ProviderUnavailable,
    }
}

/// Renders the DaisyUI outlined "Continue with Google" link button with an inline Google "G" SVG.
/// Returns empty view when `enabled` is `false` (i.e. `Option<GoogleOAuthPortalConfig>` is `None`).
#[component]
pub async fn google_sign_in_button(
    /// Request context for localized text.
    cx: &Cx,
    /// Pre-built initiation URL (e.g. `/auth/google?redirect=...&locale=...`).
    #[into]
    href: String,
    /// Whether Google Sign-In is enabled on this portal (`GOOGLE_CLIENT_ID` configured).
    enabled: bool,
    /// Set `true` to suppress the horizontal `or` divider above the button.
    #[default]
    hide_divider: bool,
    /// Optional label override; defaults to localized "Continue with Google".
    #[default]
    label_override: Option<String>,
    /// Extra attributes merged onto the `<a>` element.
    #[default]
    mut attrs: Attributes,
) -> Result<impl View> {
    let label = label_override.unwrap_or_else(|| plain(cx, t!(oauth_continue_google)));

    Ok(view! {
        if enabled {
            <div class="space-y-4">
                if !hide_divider {
                    <div class="divider text-xs uppercase text-base-content/50">
                        (t!(oauth_or_divider))
                    </div>
                }
                <a
                    href=(href)
                    class=(class!("btn btn-outline w-full gap-2 font-medium normal-case", attrs.remove("class")))
                    (attrs)
                >
                    <svg
                        xmlns="http://www.w3.org/2000/svg"
                        viewBox="0 0 24 24"
                        class="h-5 w-5 shrink-0"
                        aria-hidden="true"
                    >
                        <path
                            fill="#4285F4"
                            d="M23.49 12.27c0-.79-.07-1.54-.19-2.27H12v4.51h6.47c-.29 1.48-1.14 2.73-2.4 3.58v3h3.86c2.26-2.09 3.56-5.17 3.56-8.82z"
                        />
                        <path
                            fill="#34A853"
                            d="M12 24c3.24 0 5.95-1.08 7.93-2.91l-3.86-3c-1.08.72-2.45 1.16-4.07 1.16-3.13 0-5.78-2.11-6.73-4.96H1.29v3.09C3.26 21.3 7.31 24 12 24z"
                        />
                        <path
                            fill="#FBBC05"
                            d="M5.27 14.29c-.24-.72-.38-1.49-.38-2.29s.14-1.57.38-2.29V6.62H1.29C.47 8.24 0 10.06 0 12s.47 3.76 1.29 5.38l3.98-3.09z"
                        />
                        <path
                            fill="#EA4335"
                            d="M12 4.75c1.77 0 3.35.61 4.6 1.8l3.42-3.42C17.95 1.19 15.24 0 12 0 7.31 0 3.26 2.7 1.29 6.62l3.98 3.09c.95-2.85 3.6-4.96 6.73-4.96z"
                        />
                    </svg>
                    <span>(label)</span>
                </a>
            </div>
        }
    })
}
