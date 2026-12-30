//! Email worker: delivers queued emails on Pub/Sub events.
use anyhow::Context;
use api_core::{settings, startup::run, sys};
use db_core::connection::create_connection_pool_lazy;
use std::net::TcpListener;

mod apis;
/// Calendar sync emails.
mod calendar_emails;
/// Worker configuration.
pub mod config;
/// Turns Pub/Sub events into sent emails.
pub mod processor;
/// Email delivery providers.
pub mod provider;
/// Enquiry and request-to-book emails.
mod request_emails;
#[cfg(test)]
mod tests;
/// Staff invite, password reset link, and turnover comment emails.
mod turnover_emails;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

    // Initialize tracing
    api_core::tracing_utils::init_subscriber(env!("CARGO_PKG_NAME"));

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    tracing::info!("Starting email_worker service");

    // Get settings
    let config = settings::get_settings().context("Could not load settings")?;

    // Create lazy database connection pool (never log raw connection strings)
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
    tracing::info!("Starting email_worker server on port: {}", &http_port);

    let listener =
        TcpListener::bind(&address).context(format!("Failed to bind to address {}", address))?;
    let served = run(
        listener,
        db_connection_pool,
        apis::configure_routes,
        config.clone(),
    )?
    .await
    .context("Server error");

    // Send any buffered spans before the instance goes away.
    api_core::tracing_utils::shutdown_telemetry().await;
    served
}
