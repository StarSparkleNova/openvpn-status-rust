use std::{
    collections::HashSet,
    env, fs,
    io::Read,
    net::{IpAddr, TcpStream, ToSocketAddrs},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context, Result};
use serde::Deserialize;

/// One OpenVPN server whose management interface we poll.
#[derive(Debug, Clone, Deserialize)]
pub struct ServerConfig {
    pub name: String,
    pub host: String,
    #[serde(default = "default_man_port")]
    pub man_port: u16,
    /// Management interface password (only if `management ... pw-file` is used).
    #[serde(default)]
    pub man_pwd: Option<String>,
    /// Only merge ROUTING_TABLE entries whose public IP is inside this CIDR.
    #[serde(default)]
    pub netmask: Option<String>,
}

fn default_man_port() -> u16 {
    7505
}

/// True when `bind` refers to the local host only (loopback IP or `localhost`).
fn is_loopback(bind: &str) -> bool {
    match bind.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => bind.eq_ignore_ascii_case("localhost"),
    }
}

/// Top-level application configuration.
///
/// Sources, in increasing priority: defaults -> `config.toml` -> `STATUS_*` env vars.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub bind: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub database_url: String,
    pub geoip_db: Option<PathBuf>,
    pub servers_dir: Option<PathBuf>,
    /// How often to ask OpenVPN for a full `status 3` dump.
    pub poll_interval_secs: u64,
    /// `bytecount N` interval requested from OpenVPN.
    pub bytecount_interval_secs: u64,
    /// How often batched `>BYTECOUNT_CLI` updates are flushed to browsers.
    pub update_flush_secs: u64,
    /// Window (seconds) used to coalesce connect-after-disconnect into a reconnect.
    pub event_dedup_secs: i64,
    /// Delete persisted events older than this many days (0 = keep forever).
    pub retention_days: u64,
    /// Number of history samples retained per server for the stats chart.
    pub history_points: usize,
    /// Free tile server for the map view. Empty string disables the map.
    pub map_tile_url: String,
    /// Inline server definitions (`[[servers]]` in TOML).
    pub servers: Vec<ServerConfig>,
    /// Auto-discover running OpenVPN management interfaces on startup (default on).
    pub auto_discover: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            bind: "127.0.0.1".into(),
            port: 3013,
            username: None,
            password: None,
            database_url: "sqlite://data.sqlite".into(),
            geoip_db: None,
            servers_dir: Some(PathBuf::from("servers")),
            poll_interval_secs: 5,
            bytecount_interval_secs: 5,
            update_flush_secs: 5,
            event_dedup_secs: 60,
            retention_days: 0,
            history_points: 720,
            map_tile_url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
            servers: Vec::new(),
            auto_discover: true,
        }
    }
}

impl Config {
    pub fn load() -> Result<Config> {
        let path = env::var("STATUS_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("config.toml"));

        let mut cfg = if path.exists() {
            let text = fs::read_to_string(&path)
                .with_context(|| format!("reading config {}", path.display()))?;
            toml::from_str(&text).with_context(|| format!("parsing config {}", path.display()))?
        } else {
            tracing::warn!(path = %path.display(), "config file not found; using defaults and environment");
            Config::default()
        };

        // Environment overrides.
        if let Ok(v) = env::var("STATUS_BIND") {
            cfg.bind = v;
        }
        if let Ok(v) = env::var("STATUS_PORT") {
            cfg.port = v.parse().context("STATUS_PORT must be a number")?;
        }
        if let Ok(v) = env::var("STATUS_USERNAME") {
            cfg.username = Some(v);
        }
        if let Ok(v) = env::var("STATUS_PASSWORD") {
            cfg.password = Some(v);
        }
        if let Ok(v) = env::var("STATUS_DATABASE_URL") {
            cfg.database_url = v;
        }
        if let Ok(v) = env::var("STATUS_GEOIP_DB") {
            cfg.geoip_db = Some(PathBuf::from(v));
        }
        if let Ok(v) = env::var("STATUS_MAP_TILE_URL") {
            cfg.map_tile_url = v;
        }
        if let Ok(v) = env::var("STATUS_AUTO_DISCOVER") {
            cfg.auto_discover = matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
        }

        // Auto-discover a GeoLite2 database if none configured.
        if cfg.geoip_db.is_none() {
            for candidate in ["GeoLite2-City.mmdb", "/usr/share/GeoIP/GeoLite2-City.mmdb"] {
                let p = PathBuf::from(candidate);
                if p.exists() {
                    cfg.geoip_db = Some(p);
                    break;
                }
            }
        }

        // Merge server definitions from a directory of JSON files (Docker-friendly).
        if let Some(dir) = cfg.servers_dir.clone() {
            if dir.is_dir() {
                let mut files: Vec<PathBuf> = fs::read_dir(&dir)
                    .with_context(|| format!("reading servers dir {}", dir.display()))?
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
                    .collect();
                files.sort();
                for p in files {
                    let text = fs::read_to_string(&p)
                        .with_context(|| format!("reading {}", p.display()))?;
                    let sc: ServerConfig = serde_json::from_str(&text)
                        .with_context(|| format!("parsing {}", p.display()))?;
                    tracing::info!(server = %sc.name, file = %p.display(), "loaded server");
                    cfg.servers.push(sc);
                }
            }
        }

        // Auto-discover running OpenVPN management interfaces so the common case
        // needs no configuration at all. Discovered servers are merged in (deduped
        // against explicitly configured ones by host:port).
        if cfg.auto_discover {
            let discovered = discover_servers();
            let mut added = 0usize;
            for sc in discovered {
                let exists = cfg
                    .servers
                    .iter()
                    .any(|e| e.host == sc.host && e.man_port == sc.man_port);
                if !exists {
                    cfg.servers.push(sc);
                    added += 1;
                }
            }
            if added > 0 {
                tracing::info!(
                    count = added,
                    "auto-discovered OpenVPN management interfaces"
                );
            }
        }

        if cfg.username.is_some() {
            match cfg.password.as_deref() {
                Some(p) if !p.is_empty() => {}
                _ => anyhow::bail!("authentication enabled (username set) but password is empty"),
            }
        } else {
            tracing::warn!("HTTP authentication is disabled: set username/password to enable it");
            if !is_loopback(&cfg.bind) {
                tracing::warn!(
                    bind = %cfg.bind,
                    "DANGER: listening on a non-loopback address with no authentication; \
                     the dashboard and client-disconnect controls are reachable by anyone \
                     who can connect to this port"
                );
            }
        }
        if cfg.servers.is_empty() {
            tracing::warn!("no OpenVPN servers configured and auto-discovery found none");
        }
        Ok(cfg)
    }

    pub fn auth_enabled(&self) -> bool {
        self.username.is_some()
    }
}

// ---------------------------------------------------------------------------
// Zero-config server auto-discovery
// ---------------------------------------------------------------------------

/// Discover running OpenVPN management interfaces with no configuration.
///
/// Two strategies are combined:
/// 1. Parse `openvpn` process command lines for `--management <host> <port> [pw]`
///    (precise, and recovers the password from a `--management ... pw-file`).
/// 2. Probe local listening TCP ports for the OpenVPN management banner
///    (`>INFO:` / `>PASSWORD:`), which catches instances whose process args are
///    not visible (containers, `hidepid`, etc.).
pub fn discover_servers() -> Vec<ServerConfig> {
    let mut found: Vec<ServerConfig> = Vec::new();
    let mut seen: HashSet<(String, u16)> = HashSet::new();

    for sc in discover_from_processes() {
        if seen.insert((sc.host.clone(), sc.man_port)) {
            found.push(sc);
        }
    }

    for port in listening_ports() {
        if found.len() >= 64 {
            break;
        }
        let host = "127.0.0.1".to_string();
        if seen.contains(&(host.clone(), port)) {
            continue;
        }
        if probe_openvpn(&host, port) {
            seen.insert((host.clone(), port));
            found.push(ServerConfig {
                name: format!("Auto :{port}"),
                host,
                man_port: port,
                man_pwd: None,
                netmask: None,
            });
        }
    }

    found
}

fn discover_from_processes() -> Vec<ServerConfig> {
    let mut out = Vec::new();
    let dir = match fs::read_dir("/proc") {
        Ok(d) => d,
        Err(_) => return out,
    };
    for entry in dir.flatten() {
        let pid = entry.file_name();
        let cmdline = match fs::read(entry.path().join("cmdline")) {
            Ok(c) => c,
            Err(_) => continue,
        };
        if cmdline.is_empty() {
            continue;
        }
        let args: Vec<String> = cmdline
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        let is_openvpn = args.iter().any(|a| {
            let base = a.rsplit('/').next().unwrap_or(a);
            base == "openvpn" || base.starts_with("openvpn-")
        });
        if !is_openvpn {
            continue;
        }
        if let Some((host, port, pwfile)) = parse_management_args(&args) {
            let man_pwd = pwfile
                .and_then(|f| fs::read_to_string(f).ok())
                .and_then(|s| s.lines().next().map(str::to_string));
            out.push(ServerConfig {
                name: format!("Auto ({})", pid.to_string_lossy()),
                host: normalize_host(&host),
                man_port: port,
                man_pwd,
                netmask: None,
            });
        }
    }
    out
}

/// Parse `--management <host> <port> [pw-file]` out of an argv list.
fn parse_management_args(args: &[String]) -> Option<(String, u16, Option<String>)> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--management" || args[i] == "management" {
            let host = args.get(i + 1)?.clone();
            let port = args.get(i + 2)?.parse::<u16>().ok()?;
            let pwfile = args.get(i + 3).filter(|s| !s.starts_with('-')).cloned();
            return Some((host, port, pwfile));
        }
        i += 1;
    }
    None
}

/// Map wildcard bind addresses to loopback for connecting.
fn normalize_host(host: &str) -> String {
    match host {
        "0.0.0.0" | "::" | "[::]" => "127.0.0.1".to_string(),
        h => h.to_string(),
    }
}

/// Local TCP ports in the LISTEN state, read from `/proc/net/tcp{,6}`.
fn listening_ports() -> Vec<u16> {
    let mut ports = Vec::new();
    for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = fs::read_to_string(path) {
            for line in text.lines().skip(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() < 4 || cols[3] != "0A" {
                    continue; // 0A == TCP_LISTEN
                }
                if let Some((_ip, port_hex)) = cols[1].rsplit_once(':') {
                    if let Ok(port) = u16::from_str_radix(port_hex, 16) {
                        ports.push(port);
                    }
                }
            }
        }
    }
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// Connect and check whether the peer speaks the OpenVPN management protocol.
fn probe_openvpn(host: &str, port: u16) -> bool {
    let addrs = match (host, port).to_socket_addrs() {
        Ok(a) => a,
        Err(_) => return false,
    };
    for addr in addrs {
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
            let mut buf = [0u8; 128];
            if let Ok(n) = stream.read(&mut buf) {
                let line = String::from_utf8_lossy(&buf[..n]);
                let t = line.trim_start();
                if t.starts_with(">INFO:") || t.starts_with(">PASSWORD:") {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_management_args() {
        let r = parse_management_args(&args(&[
            "openvpn",
            "--config",
            "x",
            "--management",
            "127.0.0.1",
            "7656",
            "/etc/openvpn/pw",
        ]))
        .unwrap();
        assert_eq!(r.0, "127.0.0.1");
        assert_eq!(r.1, 7656);
        assert_eq!(r.2.as_deref(), Some("/etc/openvpn/pw"));

        let r2 =
            parse_management_args(&args(&["openvpn", "--management", "0.0.0.0", "1194"])).unwrap();
        assert_eq!(r2.1, 1194);
        assert_eq!(r2.2, None);

        assert!(parse_management_args(&args(&["openvpn", "--config", "x"])).is_none());
    }

    #[test]
    fn normalizes_wildcard_hosts() {
        assert_eq!(normalize_host("0.0.0.0"), "127.0.0.1");
        assert_eq!(normalize_host("::"), "127.0.0.1");
        assert_eq!(normalize_host("10.0.0.5"), "10.0.0.5");
    }
}
