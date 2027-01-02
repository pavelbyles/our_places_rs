//! Functions to read settings file

use config::{Config, ConfigError, File};
use serde::Deserialize;
use std::fmt;

// Overarching settings model
/// A service's configuration.
#[derive(Debug, Deserialize, Clone)]
pub struct Settings {
    /// Where the service listens.
    pub server: Server,
    /// Database connection.
    pub database: DatabaseSettings,
    /// Logging.
    pub log: Log,
    /// Environment it runs in.
    pub env: Env,
    /// Application behaviour.
    pub application: Application,
    /// Feature switches.
    pub feature_flags: FeatureFlags,
}

// Feature flags model
/// Feature switches.
#[derive(Debug, Deserialize, Clone)]
pub struct FeatureFlags {
    /// Whether listings can be permanently deleted.
    pub enable_hard_deletes: bool,
}

/// How long a `pending` booking holds its dates when no setting is given.
pub const DEFAULT_PENDING_HOLD_MINUTES: i32 = 120;

// Application settings model
/// Application behaviour settings.
#[derive(Debug, Deserialize, Clone)]
pub struct Application {
    /// Attempts allowed when generating a booking's confirmation code.
    pub max_attempts: u32,
    /// How long a new `pending` booking holds its dates, in minutes. Set via
    /// `[application] pending_hold_minutes` or `EA__APPLICATION__PENDING_HOLD_MINUTES`.
    #[serde(default = "default_pending_hold_minutes")]
    pub pending_hold_minutes: i32,
    /// Grace window, in seconds, within which an exchange rate submitted as
    /// "effective now" is not treated as backdated. Set via
    /// `[application] rate_effective_grace_seconds` or
    /// `EA__APPLICATION__RATE_EFFECTIVE_GRACE_SECONDS`; must be 1-300.
    #[serde(default = "default_rate_effective_grace_seconds")]
    pub rate_effective_grace_seconds: i64,
    /// Longest stay a quote or hold accepts, in nights. It only stops absurd
    /// date ranges: pricing loops per night, on a public endpoint. Set via
    /// `[application] max_stay_nights` or `EA__APPLICATION__MAX_STAY_NIGHTS`.
    #[serde(default = "default_max_stay_nights")]
    pub max_stay_nights: i64,
    /// How long a host has to answer a request to book, in hours, before it
    /// expires and releases its dates. Set via
    /// `[application] request_response_hours` or
    /// `EA__APPLICATION__REQUEST_RESPONSE_HOURS`; must be 1-720.
    #[serde(default = "default_request_response_hours")]
    pub request_response_hours: i64,
    /// How long an offer (an accepted request or a custom quote) holds its
    /// dates for the guest to proceed, in hours. Set via
    /// `[application] quote_valid_hours` or `EA__APPLICATION__QUOTE_VALID_HOURS`;
    /// must be 1-720.
    #[serde(default = "default_quote_valid_hours")]
    pub quote_valid_hours: i64,
    /// The last share of a request's response window, in percent, that counts
    /// as near expiry: the inbox badge and the host's one reminder email. Set
    /// via `[application] request_near_expiry_pct` or
    /// `EA__APPLICATION__REQUEST_NEAR_EXPIRY_PCT`; must be 1-99.
    #[serde(default = "default_request_near_expiry_pct")]
    pub request_near_expiry_pct: i64,
}

/// Hours a host has to answer a request when no setting is given.
pub const DEFAULT_REQUEST_RESPONSE_HOURS: i64 = 24;

/// Hours an offer stays open for the guest when no setting is given.
pub const DEFAULT_QUOTE_VALID_HOURS: i64 = 48;

/// Near-expiry share of a response window, in percent, when no setting is given.
pub const DEFAULT_REQUEST_NEAR_EXPIRY_PCT: i64 = 25;

/// Longest response or offer window allowed: 30 days.
pub const MAX_REQUEST_WINDOW_HOURS: i64 = 720;

fn default_request_response_hours() -> i64 {
    DEFAULT_REQUEST_RESPONSE_HOURS
}

fn default_quote_valid_hours() -> i64 {
    DEFAULT_QUOTE_VALID_HOURS
}

fn default_request_near_expiry_pct() -> i64 {
    DEFAULT_REQUEST_NEAR_EXPIRY_PCT
}

/// Longest stay accepted when no setting is given: about 10 years.
pub const DEFAULT_MAX_STAY_NIGHTS: i64 = 3650;

fn default_max_stay_nights() -> i64 {
    DEFAULT_MAX_STAY_NIGHTS
}

fn default_pending_hold_minutes() -> i32 {
    DEFAULT_PENDING_HOLD_MINUTES
}

/// Default grace window for "effective now" exchange rates, in seconds.
pub const DEFAULT_RATE_EFFECTIVE_GRACE_SECONDS: i64 = 60;

/// Largest allowed grace window: anything longer would amount to backdating.
pub const MAX_RATE_EFFECTIVE_GRACE_SECONDS: i64 = 300;

fn default_rate_effective_grace_seconds() -> i64 {
    DEFAULT_RATE_EFFECTIVE_GRACE_SECONDS
}

impl Application {
    /// Checks the stay limit, which must be positive or every booking would be
    /// refused.
    pub fn validate_max_stay_nights(&self) -> Result<(), String> {
        (self.max_stay_nights > 0).then_some(()).ok_or_else(|| {
            format!(
                "application.max_stay_nights must be positive, got {}",
                self.max_stay_nights
            )
        })
    }

    /// Checks the request windows: both window lengths must be 1-720 hours and
    /// the near-expiry share 1-99 percent.
    pub fn validate_request_windows(&self) -> Result<(), String> {
        let hours = 1..=MAX_REQUEST_WINDOW_HOURS;
        let checks = [
            (
                "request_response_hours",
                self.request_response_hours,
                hours.contains(&self.request_response_hours),
                "1-720",
            ),
            (
                "quote_valid_hours",
                self.quote_valid_hours,
                hours.contains(&self.quote_valid_hours),
                "1-720",
            ),
            (
                "request_near_expiry_pct",
                self.request_near_expiry_pct,
                (1..=99).contains(&self.request_near_expiry_pct),
                "1-99",
            ),
        ];
        checks
            .into_iter()
            .find(|(_, _, ok, _)| !ok)
            .map_or(Ok(()), |(key, value, _, range)| {
                Err(format!("application.{key} must be {range}, got {value}"))
            })
    }

    /// The rate grace window, or why the configured value is invalid.
    pub fn rate_effective_grace(&self) -> Result<chrono::Duration, String> {
        (1..=MAX_RATE_EFFECTIVE_GRACE_SECONDS)
            .contains(&self.rate_effective_grace_seconds)
            .then(|| chrono::Duration::seconds(self.rate_effective_grace_seconds))
            .ok_or_else(|| {
                format!(
                    "application.rate_effective_grace_seconds must be 1-{MAX_RATE_EFFECTIVE_GRACE_SECONDS}, got {}",
                    self.rate_effective_grace_seconds
                )
            })
    }
}

// Server model
/// Where the service listens.
#[derive(Debug, Deserialize, Clone)]
pub struct Server {
    /// Address to bind.
    pub host: String,
    /// Port to bind.
    pub port: u16,
}

// Database settings model
/// Database connection settings.
#[derive(Deserialize, Clone)]
pub struct DatabaseSettings {
    /// Database user (fallback when `database_url` is unset).
    #[serde(default = "default_db_username")]
    pub username: String,
    /// Optional password override (overrides any URL password when non-empty).
    #[serde(default)]
    pub password: Option<String>,
    /// Database port (fallback when `database_url` is unset).
    #[serde(default = "default_db_port")]
    pub port: u16,
    /// Database host (fallback when `database_url` is unset).
    #[serde(default = "default_db_host")]
    pub host: String,
    /// Database name (fallback when `database_url` is unset).
    #[serde(default = "default_db_name")]
    pub database_name: String,
    /// Full connection URL (TCP locally/CI, or Cloud SQL Unix socket `?host=/cloudsql/...`).
    #[serde(default)]
    pub database_url: Option<String>,
    /// Optional PostgreSQL schema attached as `search_path`.
    #[serde(default)]
    pub schema: Option<String>,
    /// Maximum connections in the pool (`EA__DATABASE__MAX_CONNECTIONS`, default `5`).
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    /// Idle connection timeout in seconds (default `60`).
    #[serde(default = "default_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
    /// Maximum connection lifetime in seconds (default `1800`).
    #[serde(default = "default_max_lifetime_secs")]
    pub max_lifetime_secs: u64,
    /// Connection acquire timeout in seconds (default `10`).
    #[serde(default = "default_acquire_timeout_secs")]
    pub acquire_timeout_secs: u64,
}

fn default_db_username() -> String {
    "postgres".to_string()
}

fn default_db_port() -> u16 {
    5432
}

fn default_db_host() -> String {
    "localhost".to_string()
}

fn default_db_name() -> String {
    "our_places".to_string()
}

fn default_max_connections() -> u32 {
    db_core::connection::DEFAULT_MAX_CONNECTIONS
}

fn default_idle_timeout_secs() -> u64 {
    db_core::connection::DEFAULT_IDLE_TIMEOUT_SECS
}

fn default_max_lifetime_secs() -> u64 {
    db_core::connection::DEFAULT_MAX_LIFETIME_SECS
}

fn default_acquire_timeout_secs() -> u64 {
    db_core::connection::DEFAULT_ACQUIRE_TIMEOUT_SECS
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            username: default_db_username(),
            password: None,
            port: default_db_port(),
            host: default_db_host(),
            database_name: default_db_name(),
            database_url: None,
            schema: None,
            max_connections: default_max_connections(),
            idle_timeout_secs: default_idle_timeout_secs(),
            max_lifetime_secs: default_max_lifetime_secs(),
            acquire_timeout_secs: default_acquire_timeout_secs(),
        }
    }
}

impl fmt::Debug for DatabaseSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_url = self
            .database_url
            .as_deref()
            .map(db_core::connection::redact_database_url);
        let redacted_pw = self
            .password
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|_| "[REDACTED]");
        f.debug_struct("DatabaseSettings")
            .field("username", &self.username)
            .field("password", &redacted_pw)
            .field("port", &self.port)
            .field("host", &self.host)
            .field("database_name", &self.database_name)
            .field("database_url", &redacted_url)
            .field("schema", &self.schema)
            .field("max_connections", &self.max_connections)
            .field("idle_timeout_secs", &self.idle_timeout_secs)
            .field("max_lifetime_secs", &self.max_lifetime_secs)
            .field("acquire_timeout_secs", &self.acquire_timeout_secs)
            .finish()
    }
}

// Log level model
/// Logging settings.
#[derive(Debug, Deserialize, Clone)]
pub struct Log {
    /// Log level filter.
    pub level: String,
}

// Environment model
/// The environment a service runs in.
#[derive(Clone, Debug, Deserialize)]
pub enum Env {
    /// A developer's machine.
    Development,
    /// Automated tests.
    Testing,
    /// The live service.
    Production,
}

impl fmt::Display for Env {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Env::Development => write!(f, "Development"),
            Env::Testing => write!(f, "Testing"),
            Env::Production => write!(f, "Production"),
        }
    }
}

impl TryFrom<String> for Env {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        match s.to_lowercase().as_str() {
            "development" => Ok(Self::Development),
            "testing" => Ok(Self::Testing),
            "production" => Ok(Self::Production),
            other => Err(format!(
                "{} is not a supported environment. Use either 'Development', 'Testing' or 'Production'.",
                other
            )),
        }
    }
}

impl DatabaseSettings {
    fn to_connect_config(&self) -> db_core::connection::DbConnectConfig {
        db_core::connection::DbConnectConfig {
            database_url: self.database_url.clone(),
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone(),
            password: self.password.clone(),
            database_name: self.database_name.clone(),
            schema: self.schema.clone(),
        }
    }

    /// Builds [`sqlx::postgres::PgConnectOptions`] from the standardized settings.
    pub fn connect_options(
        &self,
    ) -> Result<sqlx::postgres::PgConnectOptions, db_core::connection::DbConnectionError> {
        db_core::connection::build_connect_options(&self.to_connect_config())
    }

    /// Returns the validated pool lifecycle configuration for this service.
    pub fn pool_config(&self) -> db_core::connection::DbPoolConfig {
        db_core::connection::DbPoolConfig {
            max_connections: self.max_connections,
            idle_timeout_secs: self.idle_timeout_secs,
            max_lifetime_secs: self.max_lifetime_secs,
            acquire_timeout_secs: self.acquire_timeout_secs,
        }
    }

    /// Returns a non-sensitive summary of the target database host/URL, DB name, and schema.
    pub fn safe_target_summary(&self) -> String {
        db_core::connection::safe_target_summary(&self.to_connect_config())
    }
}

// Load settings
// ... (structs and impls remain the same) ...

/// Resolves and loads application configuration settings based on the runtime environment.
pub fn get_settings() -> Result<Settings, ConfigError> {
    dotenvy::dotenv().ok();

    const DEFAULT_CONFIG_FILE: &str = "config/Default.toml";
    const ENV_CONFIG_PREFIX: &str = "config/";
    const RUN_ENV_VAR: &str = "RUN_ENV";
    const DEFAULT_RUN_ENV: &str = "Development";

    // 1. Determine the current run environment.
    let run_env_str = std::env::var(RUN_ENV_VAR).unwrap_or_else(|_| DEFAULT_RUN_ENV.into());

    let environment: Env = run_env_str
        .clone()
        .try_into()
        .map_err(|e: String| ConfigError::Message(e))?;

    // 2. Build the path for the environment-specific configuration file.
    let env_config_file = format!("{}{}.toml", ENV_CONFIG_PREFIX, environment);

    let settings = Config::builder()
        // Start with the base configuration file.
        .add_source(File::with_name(DEFAULT_CONFIG_FILE))
        // Layer on the environment-specific configuration.
        // .required(false) makes it non-fatal if a file for an env doesn't exist.
        .add_source(File::with_name(&env_config_file).required(false))
        // Override the 'env' field to ensure it reflects the correct, active environment.
        .set_override("env", run_env_str)?
        // Override with any environment variables (e.g., for production secrets).
        .add_source(config::Environment::with_prefix("EA").separator("__"))
        .build()?;

    settings.try_deserialize()
}

#[cfg(test)]
mod request_settings_tests {
    use super::*;
    use std::collections::HashMap;

    fn load(env: &[(&str, &str)]) -> Result<Application, ConfigError> {
        let env: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        Config::builder()
            .set_default("max_attempts", 5)?
            .add_source(
                config::Environment::with_prefix("EA__APPLICATION")
                    .separator("__")
                    .source(Some(env)),
            )
            .build()?
            .try_deserialize()
    }

    fn app(env: &[(&str, &str)]) -> Application {
        match load(env) {
            Ok(app) => app,
            Err(e) => panic!("settings: {e}"),
        }
    }

    #[test]
    fn request_windows_default_when_absent() {
        let app = app(&[]);
        assert_eq!(app.request_response_hours, 24);
        assert_eq!(app.quote_valid_hours, 48);
        assert_eq!(app.request_near_expiry_pct, 25);
        assert_eq!(app.validate_request_windows(), Ok(()));
    }

    #[test]
    fn request_windows_are_overridden_by_env_vars() {
        let app = app(&[
            ("EA__APPLICATION__REQUEST_RESPONSE_HOURS", "6"),
            ("EA__APPLICATION__QUOTE_VALID_HOURS", "72"),
            ("EA__APPLICATION__REQUEST_NEAR_EXPIRY_PCT", "10"),
        ]);
        assert_eq!(app.request_response_hours, 6);
        assert_eq!(app.quote_valid_hours, 72);
        assert_eq!(app.request_near_expiry_pct, 10);
    }

    #[test]
    fn out_of_range_request_windows_are_refused_naming_the_key() {
        for (key, value, name) in [
            (
                "EA__APPLICATION__REQUEST_RESPONSE_HOURS",
                "0",
                "request_response_hours",
            ),
            (
                "EA__APPLICATION__REQUEST_RESPONSE_HOURS",
                "-3",
                "request_response_hours",
            ),
            (
                "EA__APPLICATION__REQUEST_RESPONSE_HOURS",
                "721",
                "request_response_hours",
            ),
            (
                "EA__APPLICATION__QUOTE_VALID_HOURS",
                "0",
                "quote_valid_hours",
            ),
            (
                "EA__APPLICATION__REQUEST_NEAR_EXPIRY_PCT",
                "0",
                "request_near_expiry_pct",
            ),
            (
                "EA__APPLICATION__REQUEST_NEAR_EXPIRY_PCT",
                "100",
                "request_near_expiry_pct",
            ),
        ] {
            let err = app(&[(key, value)]).validate_request_windows();
            match err {
                Err(message) => assert!(message.contains(name), "{message}"),
                Ok(()) => panic!("{key}={value} was accepted"),
            }
        }
    }
}

/// Env var: let feed fetches reach private and loopback hosts (local only).
pub const CALENDAR_ALLOW_PRIVATE_HOSTS_ENV: &str = "EA__CALENDAR_SYNC__ALLOW_PRIVATE_HOSTS";
/// Env var: feeds the calendar sync job fetches at once.
pub const CALENDAR_JOB_CONCURRENCY_ENV: &str = "EA__CALENDAR_SYNC__JOB_CONCURRENCY";
/// Env var: an extra trusted root CA (PEM) for local fixture servers.
pub const CALENDAR_EXTRA_ROOT_CA_PATH_ENV: &str = "EA__CALENDAR_SYNC__EXTRA_ROOT_CA_PATH";
/// Set by Cloud Run on services.
pub const K_SERVICE_ENV: &str = "K_SERVICE";
/// Set by Cloud Run on jobs.
pub const CLOUD_RUN_JOB_ENV: &str = "CLOUD_RUN_JOB";
/// Feeds fetched at once by the job when no setting is given.
pub const DEFAULT_CALENDAR_JOB_CONCURRENCY: u16 = 8;

/// Calendar sync settings. Read from the environment only, never from
/// `config/*.toml`: cloud services may load `Development.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarSyncSettings {
    /// Lets feed fetches reach private and loopback hosts. Local only.
    pub allow_private_hosts: bool,
    /// Feeds the job fetches at once.
    pub job_concurrency: u16,
    /// An extra trusted root CA (PEM file). Local only.
    pub extra_root_ca_path: Option<std::path::PathBuf>,
}

impl Default for CalendarSyncSettings {
    fn default() -> Self {
        CalendarSyncSettings {
            allow_private_hosts: false,
            job_concurrency: DEFAULT_CALENDAR_JOB_CONCURRENCY,
            extra_root_ca_path: None,
        }
    }
}

/// Why the calendar sync settings were refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CalendarSettingsError {
    /// A variable couldn't be parsed.
    #[error("{0} is not valid")]
    Invalid(&'static str),
    /// A local-only toggle is set on Cloud Run.
    #[error("{0} must not be set on Cloud Run")]
    LocalOnlyOnCloud(&'static str),
}

impl CalendarSyncSettings {
    /// Reads the settings through `env`, such as `|k| std::env::var(k).ok()`.
    pub fn from_env(
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<CalendarSyncSettings, CalendarSettingsError> {
        let non_empty = |key: &str| {
            env(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let allow_private_hosts = non_empty(CALENDAR_ALLOW_PRIVATE_HOSTS_ENV)
            .map(|v| match v.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => Ok(true),
                "false" | "0" | "no" => Ok(false),
                _ => Err(CalendarSettingsError::Invalid(
                    CALENDAR_ALLOW_PRIVATE_HOSTS_ENV,
                )),
            })
            .transpose()?
            .unwrap_or(false);
        let job_concurrency = non_empty(CALENDAR_JOB_CONCURRENCY_ENV)
            .map(|v| {
                v.parse::<u16>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or(CalendarSettingsError::Invalid(CALENDAR_JOB_CONCURRENCY_ENV))
            })
            .transpose()?
            .unwrap_or(DEFAULT_CALENDAR_JOB_CONCURRENCY);
        let extra_root_ca_path = non_empty(CALENDAR_EXTRA_ROOT_CA_PATH_ENV).map(Into::into);
        Ok(CalendarSyncSettings {
            allow_private_hosts,
            job_concurrency,
            extra_root_ca_path,
        })
    }

    /// Reads the settings from the process environment.
    pub fn from_process_env() -> Result<CalendarSyncSettings, CalendarSettingsError> {
        Self::from_env(|key| std::env::var(key).ok())
    }
}

/// Refuses the local-only toggles when `env` shows a Cloud Run service or job.
/// Callers log the error at `error` and exit non-zero.
pub fn check_cloud_guard(
    settings: &CalendarSyncSettings,
    env: impl Fn(&str) -> Option<String>,
) -> Result<(), CalendarSettingsError> {
    let on_cloud = [K_SERVICE_ENV, CLOUD_RUN_JOB_ENV]
        .iter()
        .any(|key| env(key).is_some_and(|v| !v.is_empty()));
    match (
        on_cloud,
        settings.allow_private_hosts,
        &settings.extra_root_ca_path,
    ) {
        (true, true, _) => Err(CalendarSettingsError::LocalOnlyOnCloud(
            CALENDAR_ALLOW_PRIVATE_HOSTS_ENV,
        )),
        (true, _, Some(_)) => Err(CalendarSettingsError::LocalOnlyOnCloud(
            CALENDAR_EXTRA_ROOT_CA_PATH_ENV,
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod database_settings_tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;

    fn load_db(env: &[(&str, &str)]) -> Result<DatabaseSettings, ConfigError> {
        let env: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        Config::builder()
            .add_source(
                config::Environment::with_prefix("EA__DATABASE")
                    .separator("__")
                    .source(Some(env)),
            )
            .build()?
            .try_deserialize()
    }

    #[test]
    fn database_settings_loads_defaults_and_env_overrides() -> Result<(), Box<dyn std::error::Error>>
    {
        let defaults = load_db(&[])?;
        assert_eq!(defaults.host, "localhost");
        assert_eq!(defaults.port, 5432);
        assert_eq!(defaults.max_connections, 5);
        assert_eq!(defaults.idle_timeout_secs, 60);
        assert_eq!(defaults.max_lifetime_secs, 1800);
        assert_eq!(defaults.acquire_timeout_secs, 10);
        assert!(defaults.password.is_none());
        assert!(defaults.pool_config().validate().is_ok());

        let overridden = load_db(&[
            (
                "EA__DATABASE__DATABASE_URL",
                "postgres://api_usr@localhost/ourplaces?host=/cloudsql/p:r:i",
            ),
            ("EA__DATABASE__PASSWORD", "Secret_Pw_42"),
            ("EA__DATABASE__SCHEMA", "feat_151"),
            ("EA__DATABASE__MAX_CONNECTIONS", "3"),
        ])?;
        assert_eq!(overridden.max_connections, 3);
        assert_eq!(overridden.schema.as_deref(), Some("feat_151"));
        let opts = overridden.connect_options()?;
        assert_eq!(
            opts.get_socket().map(std::path::PathBuf::as_path),
            Some(Path::new("/cloudsql/p:r:i"))
        );
        Ok(())
    }

    #[test]
    fn database_settings_rejects_invalid_max_connections() -> Result<(), Box<dyn std::error::Error>>
    {
        let zero = load_db(&[("EA__DATABASE__MAX_CONNECTIONS", "0")])?;
        assert!(zero.pool_config().validate().is_err());

        assert!(load_db(&[("EA__DATABASE__MAX_CONNECTIONS", "-2")]).is_err());
        assert!(load_db(&[("EA__DATABASE__MAX_CONNECTIONS", "not_a_num")]).is_err());
        Ok(())
    }

    #[test]
    fn safe_target_summary_and_debug_redact_across_all_three_shapes() {
        let secret = "TopSecret_999";
        let shapes = [
            DatabaseSettings {
                database_url: Some(format!("postgres://u:{secret}@db.local:5432/app")),
                password: Some(secret.to_string()),
                schema: Some("feat_151".to_string()),
                ..DatabaseSettings::default()
            },
            DatabaseSettings {
                database_url: Some(format!(
                    "postgres://u@localhost/app?host=/cloudsql/p:r:i&password={secret}"
                )),
                password: Some(secret.to_string()),
                ..DatabaseSettings::default()
            },
            DatabaseSettings {
                database_url: None,
                password: Some(secret.to_string()),
                ..DatabaseSettings::default()
            },
        ];

        for cfg in shapes {
            let summary = cfg.safe_target_summary();
            let dbg = format!("{cfg:?}");
            assert!(!summary.contains(secret), "summary leaked: {summary}");
            assert!(!dbg.contains(secret), "Debug leaked: {dbg}");
        }
    }

    #[test]
    fn all_six_service_default_tomls_deserialize_without_password()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for service in [
            "booking_api",
            "listing_api",
            "user_api",
            "image_worker",
            "email_worker",
            "calendar_sync_job",
        ] {
            let path = root.join(service).join("config/Default.toml");
            let settings: Settings = Config::builder()
                .add_source(File::from(path.as_path()))
                .set_override("env", "Development")?
                .build()?
                .try_deserialize()?;
            assert!(
                settings.database.password.is_none(),
                "{service}/config/Default.toml must not define a default password"
            );
            assert!(settings.database.pool_config().validate().is_ok());
        }
        Ok(())
    }
}
