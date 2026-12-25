//! Blockseq: a self-hosted, Logseq-style outliner.
//!
//! Configuration (environment variables):
//!   `BLOCKSEQ_ADDR`      listen address            (default 127.0.0.1:3030)
//!   `BLOCKSEQ_DATA`      data directory            (default ./data); holds the
//!                      "Main" workbook (database, Markdown mirror, assets/),
//!                      other workbooks in workbooks/<name>/, and config.json
//!   `BLOCKSEQ_PASSWORD`  require this password: a sign-in page for browsers,
//!                      HTTP basic auth for other clients (optional on
//!                      localhost; required to listen on other addresses
//!                      unless `BLOCKSEQ_HOSTS` is set)
//!   `BLOCKSEQ_MAX_UPLOAD_MB`  largest file upload in MB (default 256)
//!   `BLOCKSEQ_EXPOSE_PATHS`  set to 1 to include full server paths in API
//!                      responses (assets, workbooks, usage). Unset keeps
//!                      paths relative to the data folder. A direct localhost
//!                      connection still receives an asset's full path.
//!   `BLOCKSEQ_TRUSTED_PROXIES`  reverse proxy addresses whose X-Forwarded-For
//!                      is used for the wrong-password limit (optional)
//!   `BLOCKSEQ_HOSTS`     host names to serve, comma-separated (optional; IP
//!                      addresses and localhost always work). Protects
//!                      against DNS rebinding when no password is set.
//!   `RUST_LOG`           log detail (default info)
//!
//! deploy/blockseq.env.example lists all of them with notes.

mod api;
mod auth;
mod assets;
mod backup;
mod config;
mod crypto;
mod db;
mod devices;
mod guard;
mod md;
mod session;
mod workbooks;

use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::RwLock;

use anyhow::{Context, Result};
use axum::Router;
use axum::http::{StatusCode, Uri, header};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use tokio::sync::broadcast;

#[derive(rust_embed::Embed)]
#[folder = "web/"]
struct Assets;

pub struct AppState {
    pub root: PathBuf,
    pub workbooks: workbooks::Registry,
    pub config: RwLock<config::Config>,
    pub events: broadcast::Sender<String>,
    /// Live-update streams. A new tab past the cap closes the oldest one.
    pub event_subs: Arc<api::EventSubs>,
    pub password: Option<String>,
    /// Largest upload accepted, in bytes (`BLOCKSEQ_MAX_UPLOAD_MB`).
    pub max_upload: u64,
    /// Include absolute server paths in API responses (`BLOCKSEQ_EXPOSE_PATHS`).
    pub expose_paths: bool,
    /// Host names served (`BLOCKSEQ_HOSTS`); empty = any.
    pub allowed_hosts: Vec<String>,
    /// Reverse proxies whose X-Forwarded-For is believed (`BLOCKSEQ_TRUSTED_PROXIES`).
    pub trusted_proxies: Vec<std::net::IpAddr>,
    /// Wrong-password limit per client.
    pub limiter: auth::Limiter,
    /// Browser sign-in sessions (`sessions.json`).
    pub sessions: session::Sessions,
    /// Paired devices such as the Android app (`devices.json`).
    pub devices: devices::Devices,
    /// Read-only keys for dashboards (`dashboard-keys.json`).
    pub dashboards: devices::Devices,
    /// Add-only keys for quick capture (`capture-keys.json`).
    pub captures: devices::Devices,
}

impl AppState {
    /// Tells every open tab about a change in a workbook.
    pub fn notify(&self, wb: &workbooks::Workbook, mut event: serde_json::Value) {
        event["wb"] = serde_json::Value::String(wb.id.clone());
        self.notify_all(&event);
    }

    pub fn notify_all(&self, event: &serde_json::Value) {
        // No receivers just means no other tab is open.
        let _ = self.events.send(event.to_string());
    }

    pub fn task_words(&self) -> Vec<String> {
        self.config.read().task_words()
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }

    /// The shared settings as they are on disk (the terminal password reset
    /// may have changed them). Errors if config.json is damaged.
    pub fn read_config(&self) -> Result<config::Config> {
        config::Config::load(&self.config_path())
    }
}

async fn static_file(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Assets::get(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            (
                [
                    (header::CONTENT_TYPE, mime.as_ref().to_string()),
                    (header::CACHE_CONTROL, "no-cache".to_string()),
                ],
                file.data,
            )
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Largest upload accepted when `BLOCKSEQ_MAX_UPLOAD_MB` is unset, in MB.
const DEFAULT_MAX_UPLOAD_MB: u64 = 256;

/// `1`, `true`, `yes`, or `on`. Anything else, including unset, is off.
fn flag_on(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(value) => flag_on(Some(&value)),
        Err(_) => false,
    }
}

/// True when `addr` is this machine only (`127.0.0.1`, `::1`, `localhost`).
/// `0.0.0.0` and `::` are not: they accept connections from other hosts.
fn listen_is_loopback(addr: &str) -> bool {
    let host = if let Some(rest) = addr.strip_prefix('[')
        && let Some((host, _)) = rest.split_once(']')
    {
        host
    } else {
        match addr.rsplit_once(':') {
            // A bare IPv6 address has colons and no port (`::1`).
            Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !host.contains(':') => host,
            _ => addr,
        }
    };
    let host = host.trim();
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

async fn shutdown_signal(state: Arc<AppState>) {
    let ctrl_c = tokio::signal::ctrl_c();
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = ctrl_c => {},
                _ = term.recv() => {},
            }
        }
        // Without a SIGTERM handler systemd's stop still ends the process;
        // only the tidy-up below is skipped.
        Err(e) => {
            tracing::warn!("no SIGTERM handler: {e}");
            let _ = ctrl_c.await;
        }
    }
    tracing::info!("shutting down");
    // Each workbook's lock waits for a save in progress; then the database
    // files are tidied so they are complete on their own (handy for backups).
    let tidy = tokio::task::spawn_blocking(move || {
        for wb in state.workbooks.open_workbooks() {
            if let Err(e) = db::tidy(&wb.db.lock()) {
                tracing::warn!("workbook {}: {e:#}", wb.id);
            }
        }
    });
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), tidy).await;
    // Open live-update streams never finish on their own, so don't wait on
    // them for long. Every save is already committed, so exiting is safe.
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        std::process::exit(0);
    });
}

/// Data folder for the terminal commands. `BLOCKSEQ_DATA` if set; otherwise
/// the installed service's folder (/var/lib/blockseq) when it exists and
/// ./data doesn't, so `blockseq reset-encryption-password` works on the
/// server without extra setup. Says which folder it uses.
fn cli_data_dir() -> String {
    if let Ok(dir) = std::env::var("BLOCKSEQ_DATA") {
        return dir;
    }
    let installed = "/var/lib/blockseq";
    let dir = if !std::path::Path::new("data").exists() && std::path::Path::new(installed).join("blockseq.db").exists() {
        installed
    } else {
        "data"
    };
    eprintln!("Using the data folder {dir} (set BLOCKSEQ_DATA to choose another).");
    dir.into()
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "blockseq=info".into()),
        )
        .init();

    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("blockseq {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let data_env = cli_data_dir();
    if std::env::args().nth(1).as_deref() == Some("reset-encryption-password") {
        if let Err(e) = crypto::reset_command(std::path::Path::new(&data_env)) {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("export") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        if let Err(e) = backup::export_command(std::path::Path::new(&data_env), &args) {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let addr = std::env::var("BLOCKSEQ_ADDR").unwrap_or_else(|_| "127.0.0.1:3030".into());
    let data_dir = PathBuf::from(std::env::var("BLOCKSEQ_DATA").unwrap_or_else(|_| "data".into()));
    let password = std::env::var("BLOCKSEQ_PASSWORD").ok().filter(|p| !p.is_empty());
    let allowed_hosts = guard::parse_hosts(&std::env::var("BLOCKSEQ_HOSTS").unwrap_or_default());
    // A notes database on a LAN address with neither a password nor a host
    // allowlist is readable by anyone who can route to it, and by a web page
    // that rebinds its name onto this machine. Localhost stays open so a
    // reverse proxy on the same host can be the only door.
    if !listen_is_loopback(&addr) && password.is_none() && allowed_hosts.is_empty() {
        anyhow::bail!(
            "refusing to listen on {addr} with no password and no BLOCKSEQ_HOSTS. \
             Set BLOCKSEQ_PASSWORD, or set BLOCKSEQ_HOSTS to the names you use, \
             or listen on 127.0.0.1 only (and put a proxy in front)."
        );
    }
    // BLOCKSEQ_HOSTS stops DNS rebinding, but IP addresses are always
    // accepted, so without a password anyone who can reach the port by
    // address can read and change the notes. Allowed (a firewall may already
    // limit who can reach it), but said out loud.
    if !listen_is_loopback(&addr) && password.is_none() {
        tracing::warn!(
            "listening on {addr} with no BLOCKSEQ_PASSWORD: BLOCKSEQ_HOSTS does not stop anyone \
             who reaches this port by IP address. Set a password, firewall the port, or listen on 127.0.0.1."
        );
    }
    let max_upload_mb: u64 = std::env::var("BLOCKSEQ_MAX_UPLOAD_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_MAX_UPLOAD_MB);

    std::fs::create_dir_all(&data_dir)
        .with_context(|| format!("creating {}", data_dir.display()))?;
    api::set_data_root(&data_dir);
    let cleaned = workbooks::clean_temp(&data_dir);
    if cleaned > 0 {
        tracing::info!("removed {cleaned} temporary files left by an interrupted upload, export or import");
    }
    let config = config::Config::load(&data_dir.join("config.json")).context("reading the shared settings")?;
    let state = Arc::new(AppState {
        root: data_dir.clone(),
        workbooks: workbooks::Registry::new(data_dir.clone()),
        config: RwLock::new(config),
        events: broadcast::channel(256).0,
        event_subs: Arc::new(api::EventSubs::new(api::MAX_EVENT_SUBSCRIBERS)),
        password,
        max_upload: max_upload_mb * 1024 * 1024,
        expose_paths: env_flag("BLOCKSEQ_EXPOSE_PATHS"),
        allowed_hosts,
        trusted_proxies: auth::parse_proxies(&std::env::var("BLOCKSEQ_TRUSTED_PROXIES").unwrap_or_default()),
        limiter: auth::Limiter::default(),
        sessions: session::Sessions::load(&data_dir, db::now_ms()),
        devices: devices::Devices::load(&data_dir),
        dashboards: devices::Devices::load_dashboards(&data_dir),
        captures: devices::Devices::load_captures(&data_dir),
    });
    // Open Main now, so a broken database is reported at startup.
    state
        .workbooks
        .get(workbooks::MAIN, &state.task_words())
        .context("opening the Main workbook")?;

    let api = Router::new()
        .route(
            "/page",
            get(api::get_page).put(api::put_page).delete(api::delete_page),
        )
        .route("/page/ensure", post(api::ensure_page))
        .route("/page/favorite", post(api::set_favorite))
        .route("/page/rename", post(api::rename_page))
        .route("/pages", get(api::list_pages))
        .route("/names", get(api::names))
        .route("/sidebar", get(api::sidebar))
        .route("/history", get(api::history))
        .route("/history/version", get(api::history_version))
        .route("/history/deleted", get(api::deleted_pages))
        .route("/history/restore", post(api::restore_version))
        .route("/journals", get(api::journals))
        .route("/search", get(api::search))
        .route("/block", get(api::get_block).put(api::put_block))
        .route("/tasks", get(api::tasks))
        .route("/assets", get(api::list_assets).post(api::upload_asset).delete(api::delete_asset))
        .route("/workbooks", get(api::list_workbooks).post(api::create_workbook).delete(api::delete_workbook))
        .route("/workbooks/rename", post(api::rename_workbook))
        .route("/config", get(api::get_config).put(api::put_config))
        .route("/encryption", get(api::get_encryption).put(api::put_encryption))
        .route("/encryption/pending", get(api::encryption_pending))
        .route("/encryption/sealed", get(api::sealed_pages))
        .route("/encryption/imported", get(api::get_imported_key).delete(api::done_imported_key))
        .route("/export", get(api::export))
        .route("/import", post(api::import))
        .route("/backups", get(api::list_backups))
        .route("/backups/{name}", get(api::get_backup))
        .route("/events", get(api::events))
        .route("/login", post(auth::login))
        .route("/logout", post(auth::logout))
        .route("/session", get(auth::session_info))
        .route("/devices", get(auth::list_devices).delete(auth::revoke_device))
        .route("/devices/pair", post(auth::pair_device))
        .route("/dashboard", get(api::dashboard))
        .route("/dashboard/tasks", get(api::dashboard_tasks))
        .route("/dashboard/recent", get(api::dashboard_recent))
        .route("/dashboard-keys", get(auth::list_dashboard_keys).post(auth::create_dashboard_key).delete(auth::revoke_dashboard_key))
        .route("/capture", post(api::capture).layer(axum::extract::DefaultBodyLimit::max(api::MAX_CAPTURE_BYTES)))
        .route("/capture-keys", get(auth::list_capture_keys).post(auth::create_capture_key).delete(auth::revoke_capture_key))
        .route("/health", get(api::health));

    let app = Router::new()
        .nest("/api", api)
        .route("/assets/{name}", get(api::get_asset))
        .route("/login", get(auth::login_page))
        .fallback(static_file)
        .layer(axum::extract::DefaultBodyLimit::max(100 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), auth::require_password))
        // Outermost: refuse cross-site writes and unknown host names first.
        .layer(middleware::from_fn_with_state(state.clone(), guard::check))
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    tracing::info!(
        "Blockseq listening on http://{addr}{}",
        if state.password.is_some() { " (password required)" } else { "" }
    );
    // What the optional settings were read as, so a typo shows in the log.
    let list = |v: Vec<String>, empty: &str| if v.is_empty() { empty.to_string() } else { v.join(", ") };
    tracing::info!(
        "password: {} · host names: {} · trusted proxies: {} · server paths: {}",
        if state.password.is_some() { "on" } else { "off" },
        list(state.allowed_hosts.clone(), "any"),
        list(state.trusted_proxies.iter().map(ToString::to_string).collect(), "none"),
        if state.expose_paths { "full" } else { "relative" },
    );
    axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
        .with_graceful_shutdown(shutdown_signal(state.clone()))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_listens_without_a_password() {
        assert!(listen_is_loopback("127.0.0.1:3030"));
        assert!(listen_is_loopback("[::1]:3030"));
        assert!(listen_is_loopback("::1"));
        assert!(listen_is_loopback("localhost:3030"));
        assert!(!listen_is_loopback("0.0.0.0:3030"));
        assert!(!listen_is_loopback("[::]:3030"));
        assert!(!listen_is_loopback("10.0.0.5:3030"));
    }

    #[test]
    fn expose_paths_flag_accepts_the_common_on_values() {
        assert!(flag_on(Some("1")));
        assert!(flag_on(Some(" true ")));
        assert!(flag_on(Some("YES")));
        assert!(flag_on(Some("on")));
        assert!(!flag_on(None));
        assert!(!flag_on(Some("")));
        assert!(!flag_on(Some("0")));
        assert!(!flag_on(Some("false")));
    }
}
