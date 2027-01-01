//! API for OurPlaces
//!
//! ## Overview
//!
//! Provides a functionality to manage listings and reservations
//!
//! ## List of API's
//!
//! - [x] Create user

use actix_web::web;
use anyhow::Context;
use api_core::{settings, startup::run, sys};
use db_core::connection::create_connection_pool_lazy;
use std::net::TcpListener;
use user_api::apis::configure_routes;
use user_api::oauth::GoogleOAuthService;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    // Initialize tracing
    api_core::tracing_utils::init_subscriber(env!("CARGO_PKG_NAME"));

    tracing::info!("Starting application");

    // Get settings
    let config = settings::get_settings().context("Could not load settings")?;

    // User tokens cannot be verified without it, and there is no fallback.
    api_core::auth::jwt_secret().context("Refusing to start")?;

    // Construct the shared Google OAuth service once (zero network I/O at startup) and enforce
    // Cloud Run safety guards before binding or spawning Actix workers.
    let oauth_service = web::Data::new(
        GoogleOAuthService::from_env().context("Invalid Google OAuth configuration")?,
    );

    // Create lazy database connection pool (zero DB I/O at cold start;
    // migrations and system admin bootstrap run in the db-migrate job)
    tracing::info!(
        target = %config.database.safe_target_summary(),
        max_connections = config.database.max_connections,
        "Configuring lazy database connection pool"
    );
    let connect_options = match config.database.connect_options() {
        Ok(opts) => opts,
        Err(e) => {
            tracing::error!(error = %e, "Invalid database connection settings");
            api_core::tracing_utils::shutdown_telemetry().await;
            return Err(anyhow::Error::new(e).context("Invalid database connection settings"));
        }
    };
    let db_connection_pool =
        match create_connection_pool_lazy(connect_options, &config.database.pool_config()) {
            Ok(pool) => pool,
            Err(e) => {
                tracing::error!(error = %e, "Invalid database pool settings");
                api_core::tracing_utils::shutdown_telemetry().await;
                return Err(anyhow::Error::new(e).context("Invalid database pool settings"));
            }
        };

    // Setup web server
    let http_port: u16 = sys::get_port(config.server.port);
    let address = format!("{}:{}", config.server.host, http_port);

    tracing::info!("Environment is: {}", &config.env);
    tracing::info!("Starting server on port: {}", &http_port);

    let listener = TcpListener::bind(&address)
        .context(format!("Failed to bind to random port {}", address))?;
    let served = run(
        listener,
        db_connection_pool,
        move |cfg| {
            cfg.app_data(oauth_service.clone());
            configure_routes(cfg);
        },
        config.clone(),
    )?
    .await
    .context("Server error");

    // Send any buffered spans before the instance goes away.
    api_core::tracing_utils::shutdown_telemetry().await;
    served
}
