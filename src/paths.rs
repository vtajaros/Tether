use std::env;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub db_path: PathBuf,
    pub config_path: PathBuf,
    pub socket_path: PathBuf,
}

impl AppPaths {
    pub fn resolve(
        db_override: Option<PathBuf>,
        config_override: Option<PathBuf>,
        socket_override: Option<PathBuf>,
    ) -> Self {
        let db_path = db_override
            .or_else(|| env::var_os("TETHER_DB_PATH").map(PathBuf::from))
            .unwrap_or_else(default_db_path);

        let config_path = config_override
            .or_else(|| env::var_os("TETHER_CONFIG_PATH").map(PathBuf::from))
            .unwrap_or_else(default_config_path);

        let socket_path = socket_override
            .or_else(|| env::var_os("TETHER_SOCKET_PATH").map(PathBuf::from))
            .unwrap_or_else(default_socket_path);

        Self {
            db_path,
            config_path,
            socket_path,
        }
    }

    pub fn sounds_dir(&self) -> PathBuf {
        self.db_path
            .parent()
            .map(|p| p.join("sounds"))
            .unwrap_or_else(|| PathBuf::from("/tmp/tether-sounds"))
    }
}

fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn default_db_path() -> PathBuf {
    let base = env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"));
    base.join("tether").join("tether.db")
}

pub fn default_config_path() -> PathBuf {
    let base = env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"));
    base.join("tether").join("config.toml")
}

pub fn default_socket_path() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|s| !s.is_empty()) {
        return PathBuf::from(dir).join("tether.sock");
    }
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/tether-{uid}.sock"))
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
