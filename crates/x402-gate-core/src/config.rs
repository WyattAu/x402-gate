//! Secrets via the key-file pattern (REQ-9) and the gate's settings.
//!
//! Secrets (receiver address, facilitator credential, pg DSN, redis URL)
//! load at spawn from the gate's key directory — conventionally
//! `~/.config/opencode/keys/x402-gate/` — as 0600 files referenced by name
//! in config. Contents are never committed, never echoed to logs, and never
//! pasted anywhere (fleet rule: paths only). Startup refuses to run when a
//! required key file is missing, group/world-readable, or a symlink pointing
//! outside the keys dir.

use std::fmt;
use std::path::Path;
use std::path::PathBuf;

/// Why a key file refused to load.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyFileError {
    /// The file does not exist.
    #[error("key file missing: {path}")]
    Missing {
        /// The expected path (a path, never the contents).
        path: String,
    },
    /// The path is not a regular file (directory, fifo, device…).
    #[error("key file is not a regular file: {path}")]
    NotRegularFile {
        /// The offending path.
        path: String,
    },
    /// The path is a symlink escaping the keys directory.
    #[error("key file symlink escapes keys dir: {path} -> {target}")]
    OutsideKeysDir {
        /// The symlink path.
        path: String,
        /// The resolved target.
        target: String,
    },
    /// The file's mode is group/world-readable (or writable) — secrets are
    /// 0600 or nothing.
    #[error("key file mode is insecure ({mode:o}, want 0600): {path}")]
    InsecureMode {
        /// The offending path.
        path: String,
        /// The mode that was found.
        mode: u32,
    },
    /// Reading the contents failed.
    #[error("key file read failed: {path}: {detail}")]
    Io {
        /// The offending path.
        path: String,
        /// The io error text.
        detail: String,
    },
}

/// The key directory: every secret loads from under here, at spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeysDir {
    root: PathBuf,
}

impl KeysDir {
    /// Point at a keys directory.
    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The directory path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Load one named key file, validating everything REQ-9 names.
    ///
    /// # Errors
    ///
    /// [`KeyFileError`] with a named reason per refusal case.
    pub fn load(&self, name: &str) -> Result<String, KeyFileError> {
        let path = self.root.join(name);
        let link = std::fs::symlink_metadata(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                KeyFileError::Missing {
                    path: path.display().to_string(),
                }
            } else {
                KeyFileError::Io {
                    path: path.display().to_string(),
                    detail: e.to_string(),
                }
            }
        })?;
        if link.file_type().is_symlink() {
            let root_canonical =
                std::fs::canonicalize(&self.root).map_err(|e| KeyFileError::Io {
                    path: self.root.display().to_string(),
                    detail: e.to_string(),
                })?;
            let target = std::fs::canonicalize(&path).map_err(|e| KeyFileError::Io {
                path: path.display().to_string(),
                detail: e.to_string(),
            })?;
            if !target.starts_with(&root_canonical) {
                return Err(KeyFileError::OutsideKeysDir {
                    path: path.display().to_string(),
                    target: target.display().to_string(),
                });
            }
        }
        let metadata = std::fs::metadata(&path).map_err(|e| KeyFileError::Io {
            path: path.display().to_string(),
            detail: e.to_string(),
        })?;
        if !metadata.is_file() {
            return Err(KeyFileError::NotRegularFile {
                path: path.display().to_string(),
            });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata.permissions().mode();
            // 0600 exactly: any group/other bit on a secret is a leak. The
            // reported mode is the permission bits only (no file-type bits).
            let bits = mode & 0o777;
            if bits & 0o077 != 0 {
                return Err(KeyFileError::InsecureMode {
                    path: path.display().to_string(),
                    mode: bits,
                });
            }
        }
        std::fs::read_to_string(&path)
            .map(|content| content.trim().to_string())
            .map_err(|e| KeyFileError::Io {
                path: path.display().to_string(),
                detail: e.to_string(),
            })
    }
}

impl fmt::Display for KeysDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.root.display())
    }
}

/// Which key files the secrets live in (names, not contents).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SecretKeyNames {
    /// Key file holding the estate USDC receiver address.
    #[serde(default = "default_receiver")]
    pub receiver_address: String,
    /// Key file holding the facilitator credential (optional).
    #[serde(default = "default_facilitator")]
    pub facilitator_credential: String,
    /// Key file holding the ledger pg DSN (optional; pg feature).
    #[serde(default = "default_pg_dsn")]
    pub pg_dsn: String,
    /// Key file holding the redis URL (optional; redis feature).
    #[serde(default = "default_redis_url")]
    pub redis_url: String,
}

fn default_receiver() -> String {
    "receiver-address".to_string()
}

fn default_facilitator() -> String {
    "facilitator-credential".to_string()
}

fn default_pg_dsn() -> String {
    "pg-dsn".to_string()
}

fn default_redis_url() -> String {
    "redis-url".to_string()
}

impl Default for SecretKeyNames {
    fn default() -> Self {
        Self {
            receiver_address: default_receiver(),
            facilitator_credential: default_facilitator(),
            pg_dsn: default_pg_dsn(),
            redis_url: default_redis_url(),
        }
    }
}

/// The secrets, loaded once at spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secrets {
    /// The estate USDC receiver address (402 `payTo`).
    pub receiver_address: String,
    /// The facilitator credential, when configured.
    pub facilitator_credential: Option<String>,
    /// The ledger pg DSN, when configured.
    pub pg_dsn: Option<String>,
    /// The redis URL, when configured.
    pub redis_url: Option<String>,
}

impl Secrets {
    /// Load all secrets from `keys` per `names`.
    ///
    /// # Errors
    ///
    /// [`KeyFileError`] on the first refusal — startup does not run partial.
    pub fn load(keys: &KeysDir, names: &SecretKeyNames) -> Result<Self, KeyFileError> {
        let receiver_address = keys.load(&names.receiver_address)?;
        let receiver_address = receiver_address.trim().to_string();
        let facilitator_credential = keys
            .load(&names.facilitator_credential)
            .map(|v| v.trim().to_string())
            .ok();
        let pg_dsn = keys.load(&names.pg_dsn).map(|v| v.trim().to_string()).ok();
        let redis_url = keys
            .load(&names.redis_url)
            .map(|v| v.trim().to_string())
            .ok();
        Ok(Self {
            receiver_address,
            facilitator_credential,
            pg_dsn,
            redis_url,
        })
    }
}

/// The gate's settings file (TOML); secrets are referenced by key-file
/// name, never inlined.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateSettings {
    /// Listen address for the HTTP server.
    #[serde(default = "default_listen")]
    pub listen_addr: String,
    /// Path to the catalog envelope (`x402gate.catalog.v1`).
    pub catalog_path: PathBuf,
    /// State dir for the weekly settlements envelope.
    pub state_dir: PathBuf,
    /// Dir the weekly markdown reports render into.
    pub report_dir: PathBuf,
    /// Root the products' `artifact_path`s resolve against.
    pub artifact_root: PathBuf,
    /// The keys directory (REQ-9).
    #[serde(default = "default_keys_dir")]
    pub keys_dir: PathBuf,
    /// Secret key-file names.
    #[serde(default)]
    pub keys: SecretKeyNames,
    /// The facilitator discovery URL (Roundhouse default).
    #[serde(default = "default_facilitator_url")]
    pub facilitator_url: String,
    /// The USDC asset contract on Base.
    #[serde(default = "default_usdc_asset")]
    pub usdc_asset: String,
    /// Ledger tenant for `ledger-pg`.
    #[serde(default = "default_tenant")]
    pub tenant: String,
    /// Rate limits (REQ-10).
    #[serde(default)]
    pub limits: crate::ratelimit::RateLimits,
    /// The idempotency TTL for settlement replays.
    #[serde(default = "default_idem_ttl_secs")]
    pub idempotency_ttl_secs: u64,
}

fn default_listen() -> String {
    "0.0.0.0:8080".to_string()
}

fn default_keys_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
    Path::new(&home)
        .join(".config")
        .join("opencode")
        .join("keys")
        .join("x402-gate")
}

fn default_facilitator_url() -> String {
    "https://roundhouse.wyattau.com/x402".to_string()
}

fn default_usdc_asset() -> String {
    // USDC (native) on Base mainnet.
    "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913".to_string()
}

fn default_tenant() -> String {
    "x402gate".to_string()
}

fn default_idem_ttl_secs() -> u64 {
    24 * 60 * 60
}

impl Default for GateSettings {
    fn default() -> Self {
        Self {
            listen_addr: default_listen(),
            catalog_path: PathBuf::from("state/catalog.json"),
            state_dir: PathBuf::from("state"),
            report_dir: PathBuf::from("report"),
            artifact_root: PathBuf::from("artifacts"),
            keys_dir: default_keys_dir(),
            keys: SecretKeyNames::default(),
            facilitator_url: default_facilitator_url(),
            usdc_asset: default_usdc_asset(),
            tenant: default_tenant(),
            limits: crate::ratelimit::RateLimits::default(),
            idempotency_ttl_secs: default_idem_ttl_secs(),
        }
    }
}

impl GateSettings {
    /// Load settings from a TOML file.
    ///
    /// # Errors
    ///
    /// A named error when the file is missing or does not parse.
    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        let raw = std::fs::read_to_string(path).map_err(|e| SettingsError::Io {
            path: path.display().to_string(),
            detail: e.to_string(),
        })?;
        toml::from_str(&raw).map_err(|e| SettingsError::Parse {
            path: path.display().to_string(),
            detail: e.to_string(),
        })
    }
}

/// Why settings refused to load.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    /// The settings file could not be read.
    #[error("settings read failed: {path}: {detail}")]
    Io {
        /// The settings path.
        path: String,
        /// The io error text.
        detail: String,
    },
    /// The settings file did not parse as the expected shape.
    #[error("settings parse failed: {path}: {detail}")]
    Parse {
        /// The settings path.
        path: String,
        /// The parse error text.
        detail: String,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn fresh_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "x402-keys-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn missing_file_fails_named() {
        let dir = fresh_dir("missing");
        let keys = KeysDir::at(&dir);
        let err = keys.load("receiver-address").expect_err("must fail");
        assert!(matches!(err, KeyFileError::Missing { .. }));
        assert!(err.to_string().starts_with("key file missing"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mode_0644_fails_named() {
        let dir = fresh_dir("insecure");
        let path = dir.join("receiver-address");
        std::fs::write(&path, "0xreceiver").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        }
        let keys = KeysDir::at(&dir);
        let err = keys.load("receiver-address").expect_err("must fail");
        assert!(matches!(
            err,
            KeyFileError::InsecureMode { mode: 0o644, .. }
        ));
        assert!(err.to_string().contains("insecure"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn out_of_tree_symlink_fails_named() {
        let dir = fresh_dir("symlink");
        let outside = fresh_dir("symlink-outside");
        let outside_file = outside.join("secret.txt");
        std::fs::write(&outside_file, "0xreceiver").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&outside_file, std::fs::Permissions::from_mode(0o600))
                .expect("chmod");
        }
        std::os::unix::fs::symlink(&outside_file, dir.join("receiver-address")).expect("symlink");
        let keys = KeysDir::at(&dir);
        let err = keys.load("receiver-address").expect_err("must fail");
        assert!(matches!(err, KeyFileError::OutsideKeysDir { .. }));
        assert!(err.to_string().contains("escapes"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn in_tree_symlink_with_0600_target_loads() {
        let dir = fresh_dir("symlink-ok");
        let target = dir.join("real-receiver");
        std::fs::write(&target, "0xreceiver\n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))
                .expect("chmod");
        }
        std::os::unix::fs::symlink(&target, dir.join("receiver-address")).expect("symlink");
        let keys = KeysDir::at(&dir);
        let value = keys.load("receiver-address").expect("loads");
        assert_eq!(value, "0xreceiver");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn secrets_load_once_and_trim() {
        let dir = fresh_dir("secrets");
        let receiver = dir.join("receiver-address");
        std::fs::write(&receiver, " 0xreceiver \n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&receiver, std::fs::Permissions::from_mode(0o600))
                .expect("chmod");
        }
        let secrets = Secrets::load(&KeysDir::at(&dir), &SecretKeyNames::default()).expect("loads");
        assert_eq!(secrets.receiver_address, "0xreceiver");
        assert!(secrets.facilitator_credential.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_parse_from_toml() {
        let body = r#"
catalog_path = "state/catalog.json"
state_dir = "state"
report_dir = "report"
artifact_root = "artifacts"

[limits]
per_minute = 10
per_day = 100
"#;
        let settings: GateSettings = toml::from_str(body).expect("parses");
        assert_eq!(settings.limits.per_minute, 10);
        assert_eq!(settings.limits.per_day, 100);
        assert_eq!(settings.listen_addr, "0.0.0.0:8080");
    }

    #[test]
    fn misplaced_facilitator_url_under_limits_is_rejected() {
        // 2027-01-02: a production gate.toml carried facilitator_url inside
        // [limits]; serde silently ignored it and the gate ran against the
        // placeholder default. Unknown keys now fail loudly.
        let body = r#"
catalog_path = "state/catalog.json"
state_dir = "state"
report_dir = "report"
artifact_root = "artifacts"

[limits]
per_minute = 30
per_day = 500
facilitator_url = "https://x402.roundhouseai.io"
"#;
        let err = toml::from_str::<GateSettings>(body).expect_err("must reject");
        assert!(err.to_string().contains("facilitator_url"), "{err}");
    }

    #[test]
    fn unknown_top_level_key_is_rejected() {
        let body = r#"
catalog_path = "state/catalog.json"
state_dir = "state"
report_dir = "report"
artifact_root = "artifacts"
facilatator_url = "typo"
"#;
        let err = toml::from_str::<GateSettings>(body).expect_err("must reject");
        assert!(err.to_string().contains("facilatator_url"), "{err}");
    }
}
