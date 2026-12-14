//! Minimal signed-in account security page (`/account`) for Connected Accounts and password setup.

use common::oauth::{
    AccountIdentitiesResponse, CANNOT_UNLINK_LAST_AUTH_METHOD, OAuthProvider, PortalTarget,
};
use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, try_context},
    router::{error::see_other, page, parse_query_params},
    view::{View, view},
};
use web_client::{client::UserCallError, get_api_client, oauth::GoogleOAuthPortalConfig};
use web_ui_common::components::domain::{
    connected_accounts::{
        OAUTH_CANNOT_UNLINK_QUERY_ERROR, connected_accounts, oauth_linked_notice,
        oauth_password_setup_sent, oauth_profile_error_text, oauth_unlinked_notice,
    },
    google_sign_in_button::oauth_error_from_call,
};

use crate::support::{default_landing_path, dispatch_actor, service_token};

#[derive(Deserialize, Default)]
struct AccountQuery {
    oauth_linked: Option<String>,
    oauth_unlinked: Option<String>,
    password_setup: Option<String>,
    oauth_error: Option<String>,
}

async fn load_identities(
    cx: &Cx,
    actor: &web_client::session::AdminSession,
) -> AccountIdentitiesResponse {
    let Ok(user_jwt) = service_token(cx, actor) else {
        return AccountIdentitiesResponse {
            identities: Vec::new(),
            has_password: true,
        };
    };
    match get_api_client(cx).get_my_identities_as(&user_jwt).await {
        Ok(identities) => identities,
        Err(err) => {
            tracing::warn!(error = %err, "failed to load connected accounts for admin account page");
            AccountIdentitiesResponse {
                identities: Vec::new(),
                has_password: true,
            }
        }
    }
}

/// Renders the signed-in console actor's minimal account security page (`GET /account`).
#[page("/account")]
pub async fn account_page(cx: &Cx) -> Result<impl View> {
    let actor = dispatch_actor(cx).await?;
    let identities = load_identities(cx, &actor).await;
    let q = parse_query_params::<AccountQuery>(cx).unwrap_or_default();

    let oauth_notice = if q.oauth_linked.is_some() {
        Some(oauth_linked_notice(cx))
    } else if q.oauth_unlinked.is_some() {
        Some(oauth_unlinked_notice(cx))
    } else if q.password_setup.is_some() {
        Some(oauth_password_setup_sent(cx))
    } else {
        None
    };
    let oauth_error = q
        .oauth_error
        .as_deref()
        .and_then(|raw| oauth_profile_error_text(cx, raw));
    let oauth_enabled = try_context::<GoogleOAuthPortalConfig>(cx).is_some();
    let landing = default_landing_path(actor.role);

    Ok(view! {
        <div class="mx-auto max-w-2xl space-y-6">
            <div class="flex flex-wrap items-center justify-between gap-4">
                <div class="space-y-1">
                    <h1 class="font-serif text-3xl">"Account security"</h1>
                    <p class="text-sm text-muted-foreground">
                        (actor.name) " · " (actor.email)
                    </p>
                </div>
                <a
                    id="admin-account-back-link"
                    href=(landing)
                    class="btn btn-outline btn-sm"
                >
                    "Back to console"
                </a>
            </div>
            connected_accounts(
                identities: identities,
                oauth_enabled: oauth_enabled,
                unlink_action: "/account/unlink/google",
                password_setup_action: "/account/password-setup",
                notice: oauth_notice,
                error: oauth_error,
            )
        </div>
    })
}

/// Disconnects Google sign-in from the signed-in admin/host/staff account (`POST /account/unlink/google`).
#[page(POST "/account/unlink/google")]
pub async fn unlink_google_submit(cx: &Cx) -> Result<()> {
    let actor = dispatch_actor(cx).await?;
    let user_jwt = service_token(cx, &actor)?;
    match get_api_client(cx)
        .unlink_my_identity_as(OAuthProvider::Google, &user_jwt)
        .await
    {
        Ok(()) => Err(see_other("/account?oauth_unlinked=1").into()),
        Err(UserCallError::Api(rej)) if rej.code == CANNOT_UNLINK_LAST_AUTH_METHOD => {
            Err(see_other(format!(
                "/account?oauth_error={OAUTH_CANNOT_UNLINK_QUERY_ERROR}"
            ))
            .into())
        }
        Err(err) => {
            let code = oauth_error_from_call(&err).as_str();
            Err(see_other(format!("/account?oauth_error={code}")).into())
        }
    }
}

/// Sends a password-setup email link to the signed-in admin/host/staff account (`POST /account/password-setup`).
#[page(POST "/account/password-setup")]
pub async fn password_setup_submit(cx: &Cx) -> Result<()> {
    let actor = dispatch_actor(cx).await?;
    let user_jwt = service_token(cx, &actor)?;
    match get_api_client(cx)
        .request_my_password_setup_as(PortalTarget::Admin, &user_jwt)
        .await
    {
        Ok(()) => Err(see_other("/account?password_setup=1").into()),
        Err(err) => {
            let code = oauth_error_from_call(&err).as_str();
            Err(see_other(format!("/account?oauth_error={code}")).into())
        }
    }
}
