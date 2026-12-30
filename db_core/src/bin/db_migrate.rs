//! Cloud Run Job and local CLI binary for PostgreSQL schema lifecycle,
//! SQLx migrations, and initial system admin bootstrap.
#![deny(missing_docs)]

use anyhow::{Context, Result, bail};
use db_core::connection::{
    DbConnectConfig, DbPoolConfig, build_connect_options, create_connection_pool_eager,
    ensure_droppable_schema, safe_target_summary, validate_schema_name,
};
use std::env;
use tracing_subscriber::EnvFilter;

/// Env var: primary database URL (Cloud Run / CI).
const EA_DATABASE_URL_ENV: &str = "EA__DATABASE__DATABASE_URL";
/// Env var: fallback database URL (local development).
const DATABASE_URL_ENV: &str = "DATABASE_URL";
/// Env var: optional database password override (Secret Manager).
const EA_DATABASE_PASSWORD_ENV: &str = "EA__DATABASE__PASSWORD";
/// Env var: target PostgreSQL schema name.
const EA_DATABASE_SCHEMA_ENV: &str = "EA__DATABASE__SCHEMA";
/// Env var: bootstrap password for `admin@ourplaces.io` on an empty schema.
const SYSTEM_ADMIN_PASSWORD_ENV: &str = "SYSTEM_ADMIN_PASSWORD";
/// Env var: log output format (`json` for Cloud Logging).
const LOG_FORMAT_ENV: &str = "LOG_FORMAT";
/// PostgreSQL SQLSTATE for `unique_violation` (concurrent `CREATE SCHEMA IF NOT EXISTS`).
const PG_UNIQUE_VIOLATION: &str = "23505";
/// Default schema when `EA__DATABASE__SCHEMA` is unset during `migrate`.
const DEFAULT_SCHEMA: &str = "public";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Migrate,
    DropSchema,
    Help,
}

#[derive(Debug, Clone)]
struct MigrateConfig {
    connect: DbConnectConfig,
    schema: String,
    system_admin_password: Option<String>,
}

fn parse_args<I, S>(args: I) -> Result<Command>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    let _bin = iter.next();
    let Some(sub) = iter.next() else {
        bail!("missing subcommand: expected 'migrate', 'drop-schema', or '--help'");
    };
    if iter.next().is_some() {
        bail!("unexpected extra arguments; expected a single subcommand");
    }
    match sub.as_ref() {
        "migrate" => Ok(Command::Migrate),
        "drop-schema" => Ok(Command::DropSchema),
        "--help" | "-h" => Ok(Command::Help),
        other => {
            bail!("unknown subcommand '{other}': expected 'migrate', 'drop-schema', or '--help'")
        }
    }
}

fn load_config(cmd: &Command, env_fn: impl Fn(&str) -> Option<String>) -> Result<MigrateConfig> {
    let database_url = env_fn(EA_DATABASE_URL_ENV)
        .filter(|v| !v.trim().is_empty())
        .or_else(|| env_fn(DATABASE_URL_ENV).filter(|v| !v.trim().is_empty()))
        .ok_or_else(|| {
            anyhow::anyhow!("missing database URL: set {EA_DATABASE_URL_ENV} or {DATABASE_URL_ENV}")
        })?;

    let password = env_fn(EA_DATABASE_PASSWORD_ENV).filter(|v| !v.trim().is_empty());
    let raw_schema = env_fn(EA_DATABASE_SCHEMA_ENV).filter(|v| !v.trim().is_empty());

    let schema = match cmd {
        Command::Migrate => {
            let candidate = raw_schema.as_deref().unwrap_or(DEFAULT_SCHEMA);
            validate_schema_name(candidate)
                .map_err(|e| anyhow::anyhow!(e))?
                .to_string()
        }
        Command::DropSchema => {
            let candidate = raw_schema.as_deref().ok_or_else(|| {
                anyhow::anyhow!("{EA_DATABASE_SCHEMA_ENV} is required for 'drop-schema'")
            })?;
            ensure_droppable_schema(candidate)
                .map_err(|e| anyhow::anyhow!(e))?
                .to_string()
        }
        Command::Help => DEFAULT_SCHEMA.to_string(),
    };

    let system_admin_password = env_fn(SYSTEM_ADMIN_PASSWORD_ENV).filter(|v| !v.trim().is_empty());

    let connect = DbConnectConfig {
        database_url: Some(database_url),
        host: String::new(),
        port: 5432,
        username: String::new(),
        password,
        database_name: String::new(),
        schema: None,
    };

    Ok(MigrateConfig {
        connect,
        schema,
        system_admin_password,
    })
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some(PG_UNIQUE_VIOLATION)
    )
}

fn job_pool_config() -> DbPoolConfig {
    DbPoolConfig {
        max_connections: 2,
        ..DbPoolConfig::default()
    }
}

async fn run_migrate(cfg: &MigrateConfig) -> Result<()> {
    let valid_schema = validate_schema_name(&cfg.schema)
        .map_err(|e| anyhow::anyhow!(e))?
        .to_string();

    let bootstrap_opts =
        build_connect_options(&cfg.connect).context("building bootstrap connect options")?;
    tracing::info!(
        target = %safe_target_summary(&cfg.connect),
        schema = %valid_schema,
        "Starting db-migrate migrate"
    );

    let bootstrap_pool = create_connection_pool_eager(bootstrap_opts, &job_pool_config())
        .await
        .context("connecting to PostgreSQL for schema bootstrap")?;

    // Pin session-level advisory lock to one dedicated PoolConnection so lock/unlock
    // always execute on the exact same backend session.
    let mut lock_conn = bootstrap_pool
        .acquire()
        .await
        .context("acquiring dedicated connection for advisory lock")?;

    sqlx::query("SELECT pg_advisory_lock(hashtext('db_migrate:' || $1))")
        .bind(&valid_schema)
        .execute(&mut *lock_conn)
        .await
        .context("acquiring migration advisory lock")?;

    let outcome: Result<()> = async {
        if valid_schema != DEFAULT_SCHEMA {
            let create_sql = format!("CREATE SCHEMA IF NOT EXISTS \"{valid_schema}\"");
            if let Err(err) = sqlx::query(&create_sql).execute(&mut *lock_conn).await
                && !is_unique_violation(&err)
            {
                return Err(anyhow::Error::new(err))
                    .with_context(|| format!("creating schema '{valid_schema}'"));
            }
        }

        let mut schema_connect = cfg.connect.clone();
        schema_connect.schema = Some(valid_schema.clone());
        let schema_opts =
            build_connect_options(&schema_connect).context("building schema connect options")?;
        let schema_pool = create_connection_pool_eager(schema_opts, &job_pool_config())
            .await
            .context("connecting to target schema pool")?;

        let work_res = async {
            db_core::run_migrations(&schema_pool)
                .await
                .context("running SQLx migrations")?;
            db_core::user::initialize_system_admin(
                &schema_pool,
                cfg.system_admin_password.as_deref(),
            )
            .await
            .context("initializing system admin user")?;
            Ok(())
        }
        .await;

        schema_pool.close().await;
        work_res
    }
    .await;

    let unlock_res = sqlx::query("SELECT pg_advisory_unlock(hashtext('db_migrate:' || $1))")
        .bind(&valid_schema)
        .execute(&mut *lock_conn)
        .await;
    if let Err(e) = unlock_res {
        tracing::warn!(error = %e, schema = %valid_schema, "Failed to explicitly release advisory lock");
    }
    drop(lock_conn);
    bootstrap_pool.close().await;

    outcome?;
    tracing::info!(schema = %valid_schema, "db-migrate migrate completed successfully");
    Ok(())
}

async fn run_drop_schema(cfg: &MigrateConfig) -> Result<()> {
    let valid_schema = ensure_droppable_schema(&cfg.schema)
        .map_err(|e| anyhow::anyhow!(e))?
        .to_string();

    let opts =
        build_connect_options(&cfg.connect).context("building drop-schema connect options")?;
    tracing::info!(
        target = %safe_target_summary(&cfg.connect),
        schema = %valid_schema,
        "Starting db-migrate drop-schema"
    );

    let pool = create_connection_pool_eager(opts, &job_pool_config())
        .await
        .context("connecting to PostgreSQL for drop-schema")?;

    let drop_sql = format!("DROP SCHEMA IF EXISTS \"{valid_schema}\" CASCADE");
    let res = sqlx::query(&drop_sql)
        .execute(&pool)
        .await
        .with_context(|| format!("dropping schema '{valid_schema}'"));
    pool.close().await;
    res?;

    tracing::info!(schema = %valid_schema, "db-migrate drop-schema completed successfully");
    Ok(())
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let is_json = env::var(LOG_FORMAT_ENV)
        .map(|v| v.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    if is_json {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
    }
}

fn print_usage() {
    println!("Our Places — Database Migration & Schema Lifecycle Job");
    println!();
    println!("USAGE:");
    println!("    db-migrate <SUBCOMMAND>");
    println!();
    println!("SUBCOMMANDS:");
    println!(
        "    migrate       Create schema (if needed), run SQLx migrations, and bootstrap system admin"
    );
    println!("    drop-schema   Drop a non-reserved feature branch schema (CASCADE)");
    println!("    --help, -h    Print this help message");
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    init_logging();

    let cmd = parse_args(env::args())?;
    if cmd == Command::Help {
        print_usage();
        return Ok(());
    }

    let cfg = load_config(&cmd, |k| env::var(k).ok())?;
    match cmd {
        Command::Migrate => run_migrate(&cfg).await,
        Command::DropSchema => run_drop_schema(&cfg).await,
        Command::Help => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn map_env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    #[test]
    fn parse_args_validates_subcommands() -> Result<()> {
        assert_eq!(parse_args(["db-migrate", "migrate"])?, Command::Migrate);
        assert_eq!(
            parse_args(["db-migrate", "drop-schema"])?,
            Command::DropSchema
        );
        assert_eq!(parse_args(["db-migrate", "--help"])?, Command::Help);
        assert_eq!(parse_args(["db-migrate", "-h"])?, Command::Help);

        assert!(parse_args(["db-migrate"]).is_err());
        assert!(parse_args(["db-migrate", "unknown"]).is_err());
        assert!(parse_args(["db-migrate", "migrate", "extra"]).is_err());
        Ok(())
    }

    #[test]
    fn load_config_enforces_url_and_schema_rules() -> Result<()> {
        // Missing DB URL fails
        assert!(load_config(&Command::Migrate, map_env(&[])).is_err());

        // Migrate defaults to public when schema unset
        let cfg = load_config(
            &Command::Migrate,
            map_env(&[(EA_DATABASE_URL_ENV, "postgres://u@localhost/db")]),
        )?;
        assert_eq!(cfg.schema, "public");

        // Local DATABASE_URL fallback works
        let local_cfg = load_config(
            &Command::Migrate,
            map_env(&[
                (DATABASE_URL_ENV, "postgres://u:p@localhost/db"),
                (EA_DATABASE_SCHEMA_ENV, "feat_151"),
            ]),
        )?;
        assert_eq!(local_cfg.schema, "feat_151");

        // drop-schema requires EA__DATABASE__SCHEMA
        assert!(
            load_config(
                &Command::DropSchema,
                map_env(&[(EA_DATABASE_URL_ENV, "postgres://u@localhost/db")]),
            )
            .is_err()
        );

        // drop-schema refuses reserved schemas
        for reserved in ["public", "information_schema", "pg_catalog", "pg_temp_1"] {
            assert!(
                load_config(
                    &Command::DropSchema,
                    map_env(&[
                        (EA_DATABASE_URL_ENV, "postgres://u@localhost/db"),
                        (EA_DATABASE_SCHEMA_ENV, reserved),
                    ]),
                )
                .is_err(),
                "expected refusal for {reserved}"
            );
        }

        // drop-schema accepts valid feature schema
        let drop_cfg = load_config(
            &Command::DropSchema,
            map_env(&[
                (EA_DATABASE_URL_ENV, "postgres://u@localhost/db"),
                (EA_DATABASE_SCHEMA_ENV, "feat_151_preview"),
            ]),
        )?;
        assert_eq!(drop_cfg.schema, "feat_151_preview");
        Ok(())
    }

    #[tokio::test]
    async fn migrate_and_drop_schema_integration_with_concurrency() -> Result<()> {
        dotenvy::dotenv().ok();
        let Ok(base_url) = env::var(DATABASE_URL_ENV) else {
            return Ok(());
        };
        let schema = format!(
            "test_mig_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );

        let base_connect = DbConnectConfig {
            database_url: Some(base_url),
            host: String::new(),
            port: 5432,
            username: String::new(),
            password: None,
            database_name: String::new(),
            schema: None,
        };

        // Fail fast when schema has no admin and SYSTEM_ADMIN_PASSWORD is missing
        let missing_pw_cfg = MigrateConfig {
            connect: base_connect.clone(),
            schema: schema.clone(),
            system_admin_password: None,
        };
        let fail_res = run_migrate(&missing_pw_cfg).await;
        assert!(
            fail_res.is_err(),
            "expected fail-fast without SYSTEM_ADMIN_PASSWORD on empty schema"
        );

        // Concurrent migrate runs with valid admin password serialize via advisory lock and succeed idempotently
        let valid_cfg = MigrateConfig {
            connect: base_connect.clone(),
            schema: schema.clone(),
            system_admin_password: Some("StrongTestPass_12345!".to_string()),
        };
        let (r1, r2) = tokio::join!(run_migrate(&valid_cfg), run_migrate(&valid_cfg));
        r1?;
        r2?;

        // Drop the isolated schema cleanly
        run_drop_schema(&valid_cfg).await?;
        Ok(())
    }
}
