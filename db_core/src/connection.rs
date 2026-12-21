//! Standardized PostgreSQL connection options, credential redaction, and pool lifecycle helpers.

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::fmt;
use std::str::FromStr;
use std::time::Duration;
use tracing::info;
use url::Url;

/// Default maximum connections per service pool.
pub const DEFAULT_MAX_CONNECTIONS: u32 = 5;

/// Default idle connection timeout in seconds (scale-to-zero friendly).
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 60;

/// Default maximum lifetime of a pooled connection in seconds (30 minutes).
pub const DEFAULT_MAX_LIFETIME_SECS: u64 = 1800;

/// Default pool connection acquisition timeout in seconds.
pub const DEFAULT_ACQUIRE_TIMEOUT_SECS: u64 = 10;

/// Errors returned while validating or building PostgreSQL connection options and pools.
#[derive(Debug, thiserror::Error)]
pub enum DbConnectionError {
    /// The configured database URL could not be parsed as valid PostgreSQL connection options.
    #[error("invalid database URL ({0})")]
    InvalidUrl(String),
    /// The configured schema name failed allowlist validation.
    #[error("invalid database schema name: {0}")]
    InvalidSchema(String),
    /// Attempted a destructive schema operation on a reserved PostgreSQL schema.
    #[error("refusing destructive operation on reserved schema: {0}")]
    ReservedSchema(String),
    /// Pool sizing or timeout configuration failed validation.
    #[error("invalid database pool configuration: {0}")]
    InvalidPoolConfig(String),
    /// Establishing an eager database connection pool failed.
    #[error("database pool connection failed: {0}")]
    PoolConnect(#[from] sqlx::Error),
}

/// Inputs used to construct [`PgConnectOptions`] across local dev, CI, and Cloud Run.
#[derive(Clone, PartialEq, Eq)]
pub struct DbConnectConfig {
    /// Primary PostgreSQL connection URL (TCP or Cloud SQL Unix socket `?host=/cloudsql/...`).
    pub database_url: Option<String>,
    /// Fallback TCP host when `database_url` is unset or blank.
    pub host: String,
    /// Fallback TCP port when `database_url` is unset or blank.
    pub port: u16,
    /// Fallback database user when `database_url` is unset or blank.
    pub username: String,
    /// Optional password override (non-empty values override any URL password verbatim).
    pub password: Option<String>,
    /// Fallback database name when `database_url` is unset or blank.
    pub database_name: String,
    /// Optional PostgreSQL schema attached as `options = [("search_path", schema)]`.
    pub schema: Option<String>,
}

impl fmt::Debug for DbConnectConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_url = self.database_url.as_deref().map(redact_database_url);
        let redacted_pw = self
            .password
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|_| "[REDACTED]");
        f.debug_struct("DbConnectConfig")
            .field("database_url", &redacted_url)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &redacted_pw)
            .field("database_name", &self.database_name)
            .field("schema", &self.schema)
            .finish()
    }
}

/// Connection pool sizing and lifecycle bounds for scale-to-zero Cloud Run workloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbPoolConfig {
    /// Maximum open connections in the pool (must be `>= 1`).
    pub max_connections: u32,
    /// Seconds before an idle connection is closed (must be `>= 1`).
    pub idle_timeout_secs: u64,
    /// Maximum lifetime of any connection in seconds (must be `>= 1` and `>= idle_timeout_secs`).
    pub max_lifetime_secs: u64,
    /// Maximum seconds to wait when acquiring a connection from the pool (must be `>= 1`).
    pub acquire_timeout_secs: u64,
}

impl Default for DbPoolConfig {
    fn default() -> Self {
        Self {
            max_connections: DEFAULT_MAX_CONNECTIONS,
            idle_timeout_secs: DEFAULT_IDLE_TIMEOUT_SECS,
            max_lifetime_secs: DEFAULT_MAX_LIFETIME_SECS,
            acquire_timeout_secs: DEFAULT_ACQUIRE_TIMEOUT_SECS,
        }
    }
}

impl DbPoolConfig {
    /// Validates pool sizing and timeout invariants without silent clamping.
    pub fn validate(&self) -> Result<(), DbConnectionError> {
        if self.max_connections == 0 {
            return Err(DbConnectionError::InvalidPoolConfig(
                "max_connections must be >= 1".to_string(),
            ));
        }
        if self.acquire_timeout_secs == 0 {
            return Err(DbConnectionError::InvalidPoolConfig(
                "acquire_timeout_secs must be >= 1".to_string(),
            ));
        }
        if self.idle_timeout_secs == 0 {
            return Err(DbConnectionError::InvalidPoolConfig(
                "idle_timeout_secs must be >= 1".to_string(),
            ));
        }
        if self.max_lifetime_secs == 0 {
            return Err(DbConnectionError::InvalidPoolConfig(
                "max_lifetime_secs must be >= 1".to_string(),
            ));
        }
        if self.max_lifetime_secs < self.idle_timeout_secs {
            return Err(DbConnectionError::InvalidPoolConfig(format!(
                "max_lifetime_secs ({}) must be >= idle_timeout_secs ({})",
                self.max_lifetime_secs, self.idle_timeout_secs
            )));
        }
        Ok(())
    }
}

/// Redacts embedded credentials from a PostgreSQL URL for safe logging and error reporting.
///
/// Redacts both userinfo passwords (`postgres://user:secret@...`) and case-insensitive
/// `password` query parameters (`?password=secret`). Returns `"[REDACTED_URL]"` if the
/// input cannot be parsed as a valid URL so malformed strings with embedded secrets never leak.
pub fn redact_database_url(raw: &str) -> String {
    let Ok(mut parsed) = Url::parse(raw.trim()) else {
        return "[REDACTED_URL]".to_string();
    };
    if parsed.password().is_some() {
        let _ = parsed.set_password(Some("REDACTED"));
    }
    let has_password_query = parsed
        .query_pairs()
        .any(|(k, _)| k.eq_ignore_ascii_case("password"));
    if has_password_query {
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| {
                if k.eq_ignore_ascii_case("password") {
                    (k.into_owned(), "REDACTED".to_string())
                } else {
                    (k.into_owned(), v.into_owned())
                }
            })
            .collect();
        parsed.query_pairs_mut().clear().extend_pairs(pairs);
    }
    parsed.to_string()
}

/// Validates a PostgreSQL schema identifier against `^[a-z_][a-z0-9_]{0,62}$` after trimming.
///
/// Returns the trimmed valid schema slice, or [`DbConnectionError::InvalidSchema`] if invalid.
pub fn validate_schema_name(schema: &str) -> Result<&str, DbConnectionError> {
    let trimmed = schema.trim();
    if trimmed.is_empty() || trimmed.len() > 63 {
        return Err(DbConnectionError::InvalidSchema(
            "schema name must be 1..=63 ASCII characters".to_string(),
        ));
    }
    let bytes = trimmed.as_bytes();
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0] == b'_';
    let rest_ok = bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_');
    if !first_ok || !rest_ok {
        return Err(DbConnectionError::InvalidSchema(format!(
            "schema '{trimmed}' must match ^[a-z_][a-z0-9_]{{0,62}}$"
        )));
    }
    Ok(trimmed)
}

/// Validates that a schema name is safe to drop, refusing `public`, `information_schema`, and `pg_*`.
pub fn ensure_droppable_schema(schema: &str) -> Result<&str, DbConnectionError> {
    let valid = validate_schema_name(schema)?;
    if valid == "public" || valid == "information_schema" || valid.starts_with("pg_") {
        return Err(DbConnectionError::ReservedSchema(valid.to_string()));
    }
    Ok(valid)
}

/// Returns a non-sensitive summary of the target database host/URL, database name, and schema.
pub fn safe_target_summary(cfg: &DbConnectConfig) -> String {
    let schema_label = cfg
        .schema
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    match cfg
        .database_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(url) => format!("url={}, schema={schema_label}", redact_database_url(url)),
        None => format!(
            "host={}:{}, db={}, schema={schema_label}",
            cfg.host, cfg.port, cfg.database_name
        ),
    }
}

/// Builds [`PgConnectOptions`] from a unified [`DbConnectConfig`].
///
/// # Precedence & Invariants
/// - If `database_url` is `Some` and non-empty after trimming, it is parsed first; otherwise
///   `host`, `port`, `username`, and `database_name` are used.
/// - If `password` is `Some` and non-empty after trimming, the **raw untrimmed** password is
///   applied via [`PgConnectOptions::password`], overriding any password embedded in the URL.
/// - If `schema` is `Some` and non-empty after trimming, it is validated via
///   [`validate_schema_name`] and attached via `.options([("search_path", valid)])`.
///   - **Strict `<schema>` invariant**: `search_path` is strictly `<schema>` (never
///     `<schema>,public`) so `sqlx::migrate!` creates and reads `_sqlx_migrations` inside
///     the branch schema rather than resolving `public._sqlx_migrations`.
///   - **`sqlx-postgres` 0.8.6 replacement semantics**: `.options(...)` replaces startup
///     options parsed from `database_url`, ensuring `EA__DATABASE__SCHEMA` deterministically
///     overrides any legacy URL `search_path`.
pub fn build_connect_options(cfg: &DbConnectConfig) -> Result<PgConnectOptions, DbConnectionError> {
    let mut opts = match cfg
        .database_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(url) => PgConnectOptions::from_str(url)
            .map_err(|_| DbConnectionError::InvalidUrl(redact_database_url(url)))?,
        None => PgConnectOptions::new()
            .host(&cfg.host)
            .port(cfg.port)
            .username(&cfg.username)
            .database(&cfg.database_name),
    };

    if let Some(pw) = cfg.password.as_deref().filter(|s| !s.trim().is_empty()) {
        opts = opts.password(pw);
    }

    if let Some(schema) = cfg.schema.as_deref().filter(|s| !s.trim().is_empty()) {
        let valid = validate_schema_name(schema)?;
        opts = opts.options([("search_path", valid)]);
    }

    Ok(opts)
}

fn build_pool_options(pool_cfg: &DbPoolConfig) -> Result<PgPoolOptions, DbConnectionError> {
    pool_cfg.validate()?;
    Ok(PgPoolOptions::new()
        .min_connections(0)
        .max_connections(pool_cfg.max_connections)
        .idle_timeout(Duration::from_secs(pool_cfg.idle_timeout_secs))
        .max_lifetime(Duration::from_secs(pool_cfg.max_lifetime_secs))
        .acquire_timeout(Duration::from_secs(pool_cfg.acquire_timeout_secs)))
}

/// Creates a lazy [`PgPool`] (zero network I/O at startup) with scale-to-zero lifecycle bounds.
pub fn create_connection_pool_lazy(
    options: PgConnectOptions,
    pool_cfg: &DbPoolConfig,
) -> Result<PgPool, DbConnectionError> {
    let pool_options = build_pool_options(pool_cfg)?;
    info!(
        max_connections = pool_cfg.max_connections,
        idle_timeout_secs = pool_cfg.idle_timeout_secs,
        max_lifetime_secs = pool_cfg.max_lifetime_secs,
        acquire_timeout_secs = pool_cfg.acquire_timeout_secs,
        "Creating lazy database connection pool"
    );
    Ok(pool_options.connect_lazy_with(options))
}

/// Creates an eager [`PgPool`] that immediately verifies PostgreSQL connectivity.
pub async fn create_connection_pool_eager(
    options: PgConnectOptions,
    pool_cfg: &DbPoolConfig,
) -> Result<PgPool, DbConnectionError> {
    let pool_options = build_pool_options(pool_cfg)?;
    info!(
        max_connections = pool_cfg.max_connections,
        idle_timeout_secs = pool_cfg.idle_timeout_secs,
        max_lifetime_secs = pool_cfg.max_lifetime_secs,
        acquire_timeout_secs = pool_cfg.acquire_timeout_secs,
        "Creating eager database connection pool"
    );
    pool_options
        .connect_with(options)
        .await
        .map_err(DbConnectionError::PoolConnect)
}

/// Legacy compatibility shim; removed once all services migrate in Task 5.
pub async fn create_connection_pool(db_url: &str) -> PgPool {
    let cfg = DbConnectConfig {
        database_url: Some(db_url.to_string()),
        host: String::new(),
        port: 5432,
        username: String::new(),
        password: None,
        database_name: String::new(),
        schema: None,
    };
    let pool_cfg = DbPoolConfig::default();
    match build_connect_options(&cfg).and_then(|opts| create_connection_pool_lazy(opts, &pool_cfg))
    {
        Ok(pool) => pool,
        Err(e) => {
            tracing::error!("Failed to create database connection pool: {e}");
            std::process::exit(1);
        }
    }
}

/// Legacy compatibility shim for `calendar_sync_job`; removed in Task 5.
pub async fn create_connection_pool_sized(
    db_url: &str,
    max_connections: u32,
) -> Result<PgPool, sqlx::Error> {
    let opts = PgConnectOptions::from_str(db_url)?;
    let pool_cfg = DbPoolConfig {
        max_connections: max_connections.max(1),
        ..DbPoolConfig::default()
    };
    match create_connection_pool_eager(opts, &pool_cfg).await {
        Ok(pool) => Ok(pool),
        Err(DbConnectionError::PoolConnect(e)) => Err(e),
        Err(other) => Err(sqlx::Error::Configuration(Box::new(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn base_cfg() -> DbConnectConfig {
        DbConnectConfig {
            database_url: None,
            host: "localhost".to_string(),
            port: 5432,
            username: "postgres".to_string(),
            password: None,
            database_name: "our_places".to_string(),
            schema: None,
        }
    }

    #[test]
    fn build_options_from_tcp_url_and_password_override() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut cfg = base_cfg();
        cfg.database_url = Some("postgres://api_usr:old@db.internal:5433/prod_db".to_string());
        cfg.password = Some("s@ec/ret:p%#w,1".to_string());
        cfg.schema = Some("feat_151".to_string());

        let opts = build_connect_options(&cfg)?;
        assert_eq!(opts.get_host(), "db.internal");
        assert_eq!(opts.get_port(), 5433);
        assert_eq!(opts.get_username(), "api_usr");
        assert_eq!(opts.get_database(), Some("prod_db"));
        Ok(())
    }

    #[test]
    fn build_options_from_cloudsql_unix_socket_url() -> Result<(), Box<dyn std::error::Error>> {
        let mut cfg = base_cfg();
        cfg.database_url = Some(
            "postgres://api_usr@localhost/ourplaces_db?host=/cloudsql/proj:us-central1:inst"
                .to_string(),
        );
        cfg.password = Some("  padded-secret  ".to_string());
        cfg.schema = Some("  _151_branch  ".to_string());

        let opts = build_connect_options(&cfg)?;
        assert_eq!(
            opts.get_socket().map(std::path::PathBuf::as_path),
            Some(std::path::Path::new("/cloudsql/proj:us-central1:inst"))
        );
        assert_eq!(opts.get_username(), "api_usr");
        assert_eq!(opts.get_database(), Some("ourplaces_db"));
        Ok(())
    }

    #[test]
    fn build_options_from_fallback_fields() -> Result<(), Box<dyn std::error::Error>> {
        let mut cfg = base_cfg();
        cfg.database_url = Some("   ".to_string());
        cfg.password = Some("   ".to_string());
        cfg.schema = Some("   ".to_string());

        let opts = build_connect_options(&cfg)?;
        assert_eq!(opts.get_host(), "localhost");
        assert_eq!(opts.get_port(), 5432);
        assert_eq!(opts.get_username(), "postgres");
        assert_eq!(opts.get_database(), Some("our_places"));
        Ok(())
    }

    #[test]
    fn validate_schema_name_accepts_valid_and_rejects_invalid() {
        for valid in ["public", "feat_151", "_123_abc", "a", &"a".repeat(63)] {
            assert!(
                validate_schema_name(valid).is_ok(),
                "expected valid schema: {valid}"
            );
        }
        assert_eq!(validate_schema_name("  feat_151  ").ok(), Some("feat_151"));

        for invalid in [
            "",
            "   ",
            "Public",
            "feat-151",
            "1leading_digit",
            "has space",
            "bad;drop",
            "quote\"name",
            &"a".repeat(64),
        ] {
            assert!(
                matches!(
                    validate_schema_name(invalid),
                    Err(DbConnectionError::InvalidSchema(_))
                ),
                "expected invalid schema: {invalid}"
            );
        }
    }

    #[test]
    fn ensure_droppable_schema_refuses_reserved_schemas() {
        for reserved in [
            "public",
            "information_schema",
            "pg_catalog",
            "pg_toast",
            "pg_temp_1",
        ] {
            assert!(
                matches!(
                    ensure_droppable_schema(reserved),
                    Err(DbConnectionError::ReservedSchema(_))
                ),
                "expected reserved schema refusal: {reserved}"
            );
        }
        assert_eq!(
            ensure_droppable_schema("feat_151_preview").ok(),
            Some("feat_151_preview")
        );
    }

    #[test]
    fn pool_config_validation_enforces_strict_bounds() {
        assert!(DbPoolConfig::default().validate().is_ok());

        let cases = [
            DbPoolConfig {
                max_connections: 0,
                ..DbPoolConfig::default()
            },
            DbPoolConfig {
                acquire_timeout_secs: 0,
                ..DbPoolConfig::default()
            },
            DbPoolConfig {
                idle_timeout_secs: 0,
                ..DbPoolConfig::default()
            },
            DbPoolConfig {
                max_lifetime_secs: 0,
                ..DbPoolConfig::default()
            },
            DbPoolConfig {
                idle_timeout_secs: 120,
                max_lifetime_secs: 60,
                ..DbPoolConfig::default()
            },
        ];

        for cfg in cases {
            assert!(
                matches!(cfg.validate(), Err(DbConnectionError::InvalidPoolConfig(_))),
                "expected InvalidPoolConfig for {cfg:?}"
            );
        }
    }

    #[test]
    fn redact_database_url_and_debug_never_leak_passwords() {
        let secret = "SuperSecret_12345";
        let userinfo_url = format!("postgres://api_usr:{secret}@localhost:5432/our_places");
        let query_url = format!(
            "postgres://api_usr@localhost:5432/our_places?Password={secret}&sslmode=require"
        );
        let malformed_url = format!("not a url user:{secret}@host:badport");

        let r1 = redact_database_url(&userinfo_url);
        let r2 = redact_database_url(&query_url);
        let r3 = redact_database_url(&malformed_url);

        assert!(!r1.contains(secret), "userinfo leaked: {r1}");
        assert!(r1.contains("REDACTED"), "expected REDACTED marker: {r1}");
        assert!(!r2.contains(secret), "query param leaked: {r2}");
        assert!(r2.contains("REDACTED"), "expected REDACTED marker: {r2}");
        assert!(
            r2.contains("sslmode=require"),
            "other params should remain: {r2}"
        );
        assert_eq!(r3, "[REDACTED_URL]");

        let mut cfg = base_cfg();
        cfg.database_url = Some(userinfo_url.clone());
        cfg.password = Some(secret.to_string());
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains(secret), "Debug leaked secret: {dbg}");
        let summary = safe_target_summary(&cfg);
        assert!(
            !summary.contains(secret),
            "summary leaked secret: {summary}"
        );

        let mut bad_cfg = base_cfg();
        bad_cfg.database_url = Some(malformed_url);
        let err = build_connect_options(&bad_cfg);
        match err {
            Err(DbConnectionError::InvalidUrl(msg)) => {
                assert!(!msg.contains(secret), "InvalidUrl leaked secret: {msg}");
                assert_eq!(msg, "[REDACTED_URL]");
            }
            other => panic!("expected InvalidUrl, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn create_connection_pool_eager_fails_cleanly_on_unreachable_port()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        drop(listener);

        let mut cfg = base_cfg();
        cfg.host = "127.0.0.1".to_string();
        cfg.port = port;
        let opts = build_connect_options(&cfg)?;
        let pool_cfg = DbPoolConfig {
            max_connections: 1,
            acquire_timeout_secs: 1,
            idle_timeout_secs: 5,
            max_lifetime_secs: 10,
        };
        let res = create_connection_pool_eager(opts, &pool_cfg).await;
        assert!(
            matches!(res, Err(DbConnectionError::PoolConnect(_))),
            "expected PoolConnect error, got {res:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn lazy_pool_sets_search_path_and_overrides_url_options()
    -> Result<(), Box<dyn std::error::Error>> {
        dotenvy::dotenv().ok();
        let Ok(base_url) = std::env::var(crate::DATABASE_URL_ENV) else {
            return Ok(());
        };
        let schema = format!(
            "test_conn_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let admin_opts = build_connect_options(&DbConnectConfig {
            database_url: Some(base_url.clone()),
            ..base_cfg()
        })?;
        let admin_pool = create_connection_pool_eager(
            admin_opts,
            &DbPoolConfig {
                max_connections: 2,
                ..DbPoolConfig::default()
            },
        )
        .await?;

        sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\""))
            .execute(&admin_pool)
            .await?;

        let url_with_legacy = if base_url.contains('?') {
            format!("{base_url}&options=-c%20search_path%3Dpublic")
        } else {
            format!("{base_url}?options=-c%20search_path%3Dpublic")
        };
        let lazy_opts = build_connect_options(&DbConnectConfig {
            database_url: Some(url_with_legacy),
            schema: Some(schema.clone()),
            ..base_cfg()
        })?;
        let lazy_pool = create_connection_pool_lazy(
            lazy_opts,
            &DbPoolConfig {
                max_connections: 2,
                acquire_timeout_secs: 1,
                idle_timeout_secs: 10,
                max_lifetime_secs: 30,
            },
        )?;

        let (search_path,): (String,) = sqlx::query_as("SHOW search_path")
            .fetch_one(&lazy_pool)
            .await?;
        assert_eq!(search_path, schema);

        // P1 concurrency check: 3rd concurrent acquire on max_connections=2 times out cleanly.
        let c1 = lazy_pool.acquire().await?;
        let c2 = lazy_pool.acquire().await?;
        let c3 = lazy_pool.acquire().await;
        assert!(
            matches!(c3, Err(sqlx::Error::PoolTimedOut)),
            "expected PoolTimedOut, got {c3:?}"
        );
        drop(c1);
        drop(c2);
        lazy_pool.close().await;

        sqlx::query(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
            .execute(&admin_pool)
            .await?;
        admin_pool.close().await;
        Ok(())
    }
}
