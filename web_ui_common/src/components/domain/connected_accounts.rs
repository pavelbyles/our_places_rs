//! Shared "Connected Accounts" card for linking, disconnecting, and initial password setup.

use common::oauth::{AccountIdentitiesResponse, OAuthProvider, OAuthUiError};
use topcoat::context::Cx;
use topcoat::{
    Result,
    view::{View, component, view},
};

use crate::components::domain::google_sign_in_button::oauth_error_text;
use crate::l10n::{plain, t};

/// Query parameter value for `?oauth_error=...` when unlinking the last auth method fails.
pub const OAUTH_CANNOT_UNLINK_QUERY_ERROR: &str = "cannot_unlink_last";

/// Localized notice shown after linking Google sign-in.
pub fn oauth_linked_notice(cx: &Cx) -> String {
    plain(cx, t!(oauth_identity_linked_notice))
}

/// Localized notice shown after disconnecting Google sign-in.
pub fn oauth_unlinked_notice(cx: &Cx) -> String {
    plain(cx, t!(oauth_identity_unlinked_notice))
}

/// Localized notice shown after dispatching a password setup link.
pub fn oauth_password_setup_sent(cx: &Cx) -> String {
    plain(cx, t!(oauth_set_password_sent))
}

/// Localized error shown when the user tries to unlink their last remaining sign-in method.
pub fn oauth_cannot_unlink_text(cx: &Cx) -> String {
    plain(cx, t!(oauth_err_cannot_unlink_last))
}

/// Maps a profile/account `?oauth_error=...` query parameter via the closed allowlist.
pub fn oauth_profile_error_text(cx: &Cx, raw: &str) -> Option<String> {
    if raw.trim() == OAUTH_CANNOT_UNLINK_QUERY_ERROR {
        Some(oauth_cannot_unlink_text(cx))
    } else {
        OAuthUiError::from_query(raw).map(|err| oauth_error_text(cx, err))
    }
}

/// Renders the shared "Connected Accounts" card for guest `/{locale}/profile` and admin `/account`.
#[component]
pub async fn connected_accounts(
    /// Request context for translations.
    cx: &Cx,
    /// Current user's external identities and password status.
    identities: AccountIdentitiesResponse,
    /// Whether Google Sign-In is enabled on this portal (`GOOGLE_CLIENT_ID` configured).
    oauth_enabled: bool,
    /// POST action path to unlink Google (e.g. `/{locale}/profile/identities/google/unlink` or `/account/unlink/google`).
    #[into]
    unlink_action: String,
    /// POST action path to send a password setup link (e.g. `/{locale}/profile/password-setup` or `/account/password-setup`).
    #[into]
    password_setup_action: String,
    /// Optional status notice message (already localized).
    #[default]
    notice: Option<String>,
    /// Optional error message (already localized).
    #[default]
    error: Option<String>,
) -> Result<impl View> {
    let google_identity = identities
        .identities
        .iter()
        .find(|id| id.provider == OAuthProvider::Google);
    let is_google_linked = google_identity.is_some();
    let has_password = identities.has_password;
    let can_unlink = has_password || identities.identities.len() > 1;
    let google_status = match google_identity {
        Some(id) => {
            let email = id.provider_email.as_deref().unwrap_or("Google");
            plain(cx, t!(oauth_google_connected, email: email))
        }
        None => plain(cx, t!(oauth_google_not_connected)),
    };

    let connect_action = "/auth/google/link"; // l10n-allow: unprefixed oauth action

    Ok(view! {
        <section class="rounded-[var(--radius-box,14px)] border border-base-content/10 bg-base-100 p-6 shadow-xs space-y-4">
            <div>
                <h2 class="text-lg font-medium text-base-content">(t!(oauth_connected_title))</h2>
                <p class="mt-1 text-sm text-base-content/70">(t!(oauth_connected_subtitle))</p>
            </div>

            if let Some(msg) = notice {
                <div role="status" class="alert alert-success text-sm">
                    <span>(msg)</span>
                </div>
            }
            if let Some(msg) = error {
                <div role="alert" class="alert alert-error text-sm">
                    <span>(msg)</span>
                </div>
            }

            <div class="flex flex-col gap-3 rounded-lg border border-base-content/10 p-4 sm:flex-row sm:items-center sm:justify-between">
                <div>
                    <div class="font-medium text-base-content">(t!(oauth_google_label))</div>
                    <div class="text-sm text-base-content/70">(google_status)</div>
                </div>

                if is_google_linked {
                    <form method="post" action=(unlink_action)>
                        <button
                            type="submit"
                            class="btn btn-outline btn-sm"
                            disabled=(!can_unlink)
                        >
                            (t!(oauth_disconnect_google))
                        </button>
                    </form>
                } else if oauth_enabled {
                    <form method="post" action=(connect_action)>
                        <button type="submit" class="btn btn-outline btn-sm">
                            (t!(oauth_connect_google))
                        </button>
                    </form>
                }
            </div>

            if !has_password {
                <div class="rounded-lg border border-warning/30 bg-warning/10 p-4 space-y-2">
                    <p class="text-sm text-base-content/80">
                        (t!(oauth_disconnect_disabled_hint))
                    </p>
                    <form method="post" action=(password_setup_action)>
                        <button type="submit" class="btn btn-outline btn-sm">
                            (t!(oauth_set_password_btn))
                        </button>
                    </form>
                </div>
            }
        </section>
    })
}
