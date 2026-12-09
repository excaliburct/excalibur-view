//! What the administrator sets.

use std::net::SocketAddr;
use std::path::PathBuf;

/// The port a Hyperview server serves on unless somebody says otherwise. Not
/// the port it is *found* on — that is [`hub::discover::PORT`], and the two are
/// deliberately different so a machine that cannot hold one can still do the
/// other.
pub const DEFAULT_PORT: u16 = 8714;

/// Where root's update script writes what it did, on a server in Excalibur's cloud (deploy/cloud/apply-update.sh).
pub const CLOUD_UPDATE_STATE: &str = "/var/lib/excalibur-view-update"; // WHAT: root's folder, readable by all. WHY: the server shows Fleet the outcome of the update it staged

#[derive(Clone, Debug)]
pub struct Config {
    /// What the company calls this installation. It shows in the client, so
    /// nobody marks up a drawing on the wrong server.
    pub name: String,
    pub listen: SocketAddr,
    /// Whether the API also answers HTTPS, on its own port, with the server's
    /// own certificate. Off means plain HTTP only, which is how a test or a
    /// server embedded in something else starts.
    pub tls: bool, // WHAT: HTTPS on the API's port; HYPERVIEW_TLS=off turns it off. WHY: sign-ins and drawings encrypted, the seats pinning the certificate, with no new port to open
    /// Whether plain HTTP from other computers is refused (`HYPERVIEW_HTTPS_ONLY=on`), once every seat in the office
    /// has moved to HTTPS. This machine itself (the tunnel connector) may still use plain HTTP: it never leaves the box.
    /// `Err` holds a value that isn't `on` or `off`, so the server refuses to start rather than guess.
    pub https_only: Result<bool, String>, // WHAT: the switch, or the value that didn't read. WHY: a security switch typed wrong must not quietly stay off (audit M5)
    /// Everything the server keeps: the database and the drawings.
    pub data: PathBuf,
    /// Largest drawing set it will accept, in bytes.
    pub largest_upload: u64,
    /// Hold every seat on this version. Empty means whatever is newest.
    pub pin_version: Option<String>,
    /// Where releases come from when this server mirrors rather than hosts.
    pub release_feed: Option<String>,
    /// A token for that feed, when it is a private repository.
    pub release_token: Option<String>,
    /// Browser origins allowed to call the API. Empty means none, which is the
    /// right default for a server whose clients are desktop programs.
    pub allow_origins: Vec<String>,
    /// The key whoever looks after this box uses to reach its maintenance
    /// routes. **None means those routes do not exist** — not that they are
    /// open. A shop that has not asked to be looked after should not quietly
    /// grow a remote channel into its drawings.
    pub maintenance_key: Option<String>,
    /// The SHA-256 of that key instead of the key itself (`HYPERVIEW_MAINTENANCE_KEY_SHA256`, 64 hex digits), so
    /// the machine never holds a key it could hand anybody. A server in Excalibur's cloud is given only this.
    pub maintenance_key_sha256: Option<String>, // WHAT: the key's fingerprint, when that is what was set. WHY: a stolen settings file then holds no usable key (as Roundtable keeps its own)
    /// Which release channel this installation follows: `stable` or `preview`.
    /// An administrator's choice in the program wins over this.
    pub channel: String,
    /// Whether to read the publisher's feed at all. Off unless whatever
    /// started the server turns it on, so a test or a server embedded in
    /// something else never goes out to the internet by surprise.
    pub check_for_updates: bool,
    /// Whether this server may replace its own program file with a newer
    /// signed one and restart. Only the installed Windows service does: it
    /// is the one with a service manager to start it again.
    pub replace_self: bool,
    /// Keys a plugin may be signed with besides the ones compiled in. Empty
    /// in every server that is started as a program — nothing reads it from a
    /// file, the command line or the environment — and set only by a test,
    /// which cannot hold the publisher's private key.
    pub plugin_keys_for_tests: Vec<(String, [u8; 32])>,
    /// Keys a licence may be signed with besides the ones compiled in. The
    /// same rule as `plugin_keys_for_tests`: never read from a file, the
    /// command line or the environment, set only by a test, so a test can
    /// switch Office Server parts on with a licence it really signed.
    pub license_keys_for_tests: Vec<(String, [u8; 32])>, // WHAT: a test's own licence key. WHY: parts are switched on only by a signed licence, in tests too
    /// Where the nightly off-site backup goes: a folder, or
    /// `rclone:REMOTE:bucket/folder`. None means the backup is off.
    pub offsite_target: Option<String>, // WHAT: HYPERVIEW_OFFSITE_TARGET. WHY: a copy on the same machine is not a backup (crate::offsite).
    /// The backup's own folder, apart from the data: age and rclone in its
    /// `bin`, the public key, rclone's settings, the spool and the log.
    pub offsite_work: Option<String>, // WHAT: HYPERVIEW_OFFSITE_WORK. WHY: the programs and the bucket's settings live outside what is backed up.
    /// The time of night the server runs it, on its own clock, 24-hour.
    pub offsite_at: String, // WHAT: HYPERVIEW_OFFSITE_AT, "01:30" unless set. WHY: after the office has gone home, before anyone is back.
    /// Whether View's API needs an approved device as well as a sign-in
    /// (docs/OFFICE-ENROLLMENT.md §5). The device routes themselves always
    /// check their device, whatever this says.
    pub devices: Devices, // WHAT: required for a server started for real (from_environment), not by default. WHY: as `tls`: only the Office Server started for real requires them, and there is no way to turn that off there
    /// Where the Office Server's own program folder is, holding
    /// `citadel\Citadel Server.exe` when Citadel ships inside it.
    pub program_folder: Option<PathBuf>, // WHAT: the installed program's folder, when there is one. WHY: the Citadel cell is started from beside it (crate::cell)
    /// Whether this server runs in Excalibur's cloud (`HYPERVIEW_CLOUD=on`): one company's server on its own machine,
    /// behind the web front on that machine (Caddy) which ends HTTPS for its own address (docs/CLOUD-HOSTING.md).
    /// `Err` holds a value that isn't `on` or `off`, so the server refuses to start rather than guess.
    pub cloud: Result<bool, String>, // WHAT: the cloud switch, or the value that didn't read. WHY: a switch that changes who counts as outside must never be guessed (as `https_only`)
    /// The folder root's update script writes its outcome to (`last.json`, `watch.json`, `busy`), read for Fleet's
    /// report. Only a cloud server has one.
    pub cloud_update_state: PathBuf, // WHAT: /var/lib/excalibur-view-update unless set. WHY: the server reads what root did with the update it asked for, and never writes there
}

/// Whether View's API needs an approved device as well as a sign-in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Devices {
    #[default]
    NotRequired, // WHAT: a sign-in alone, as before 0.7.0. WHY: tests and the program's own "host the drawings here" server
    Required, // WHAT: an approved device too. WHY: the Office Server started for real (docs/OFFICE-ENROLLMENT.md §5)
}

impl Default for Config {
    fn default() -> Config {
        Config {
            name: "Excalibur View".into(),
            listen: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)),
            tls: false, // WHAT: off by default. WHY: only a server started for real turns it on (from_environment)
            https_only: Ok(false), // WHAT: plain HTTP still answered. WHY: seats older than 0.7.0 speak only plain HTTP; the office turns this on once they've all moved
            data: beside_the_program(),
            // Sixty drawing sets the size of a stamped structural package.
            largest_upload: 512 * 1024 * 1024,
            pin_version: None,
            release_feed: None,
            release_token: None,
            allow_origins: Vec::new(),
            maintenance_key: None,
            maintenance_key_sha256: None, // WHAT: none. WHY: no maintenance channel until somebody sets one
            channel: "stable".into(),
            check_for_updates: false,
            replace_self: false,
            plugin_keys_for_tests: Vec::new(),
            license_keys_for_tests: Vec::new(), // WHAT: none. WHY: only the compiled-in keys sign a licence in a real server
            offsite_target: None, // WHAT: off. WHY: nothing leaves the box until someone sets it up.
            offsite_work: None, // WHAT: none. WHY: the same.
            offsite_at: "01:30".into(), // WHAT: half past one at night. WHY: the office is shut and the night's sync is done.
            devices: Devices::NotRequired, // WHAT: off. WHY: only a server started for real requires devices
            program_folder: None, // WHAT: none. WHY: only the installed service has one
            cloud: Ok(false), // WHAT: not in the cloud. WHY: an office's own server, as every server before 0.8.4
            cloud_update_state: PathBuf::from(CLOUD_UPDATE_STATE), // WHAT: root's folder for the update's outcome. WHY: read only, and only in the cloud
        }
    }
}

/// Where a server keeps its things when nobody has said.
///
/// Beside the program itself, not in whatever folder it happened to be
/// started from. Somebody who drops `hyperview-server.exe` in a folder on the
/// office server and double-clicks it should find the drawings in that same
/// folder afterwards — not in `C:\\Windows\\System32` because a shortcut had
/// a different "start in". When the program's own folder cannot be written
/// to, which is the ordinary case for `/usr/local/bin`, it falls back to the
/// working directory and says so by simply using it.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn beside_the_program() -> PathBuf {
    let here = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from));
    if let Some(here) = here {
        let scratch = here.join(".hyperview-write-test");
        if std::fs::write(&scratch, b"x").is_ok() {
            let _ = std::fs::remove_file(&scratch);
            return here.join("hyperview-data");
        }
    }
    PathBuf::from("./hyperview-data")
}

impl Config {
    /// Reads the environment. Everything has a working default, so the first
    /// run needs no configuration at all.
    #[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
    pub fn from_environment() -> Config {
        let mut config = Config::default();
        if let Ok(name) = std::env::var("HYPERVIEW_NAME") {
            if !name.trim().is_empty() {
                config.name = name;
            }
        }
        if let Ok(listen) = std::env::var("HYPERVIEW_LISTEN") {
            match listen.parse() {
                Ok(address) => config.listen = address,
                Err(_) => eprintln!(
                    "HYPERVIEW_LISTEN is not an address ({listen}); using {}",
                    config.listen
                ),
            }
        }
        config.tls = std::env::var("HYPERVIEW_TLS").map_or(true, |v| v.trim() != "off"); // WHAT: on, unless HYPERVIEW_TLS=off. WHY: every real server encrypts; off is the way out if something on a machine can't take it
        config.https_only = https_only_from(non_empty("HYPERVIEW_HTTPS_ONLY").as_deref()); // WHAT: the HTTPS-only switch. WHY: read here, refused at start if it doesn't read
        if let Ok(data) = std::env::var("HYPERVIEW_DATA") {
            config.data = PathBuf::from(data);
        }
        if let Ok(size) = std::env::var("HYPERVIEW_MAX_UPLOAD_MB") {
            if let Ok(mb) = size.parse::<u64>() {
                config.largest_upload = mb * 1024 * 1024;
            }
        }
        config.maintenance_key = non_empty("HYPERVIEW_MAINTENANCE_KEY");
        config.maintenance_key_sha256 = non_empty("HYPERVIEW_MAINTENANCE_KEY_SHA256").map(|d| d.trim().to_string()); // WHAT: the key's fingerprint, when that is what was set. WHY: checked as the server starts (run::serve)
        if let Some(channel) = non_empty("HYPERVIEW_CHANNEL") {
            config.channel = channel;
        }
        config.pin_version = non_empty("HYPERVIEW_PIN_VERSION");
        config.release_feed = non_empty("HYPERVIEW_RELEASE_FEED");
        config.release_token = non_empty("HYPERVIEW_RELEASE_TOKEN");
        if let Some(origins) = non_empty("HYPERVIEW_ALLOW_ORIGINS") {
            config.allow_origins = origins
                .split(',')
                .map(|o| o.trim().to_string())
                .filter(|o| !o.is_empty())
                .collect();
        }
        config.devices = Devices::Required; // WHAT: devices required. WHY: §5: every API call needs an approved device on the Office Server; there is deliberately no setting that turns it off
        config.offsite_target = non_empty("HYPERVIEW_OFFSITE_TARGET"); // WHAT: where the nightly backup goes. WHY: off when empty.
        config.offsite_work = non_empty("HYPERVIEW_OFFSITE_WORK"); // WHAT: the backup's own folder. WHY: its programs, key and log.
        if let Some(at) = non_empty("HYPERVIEW_OFFSITE_AT") {
            config.offsite_at = at; // WHAT: the time of night. WHY: checked as the server starts, so a typo is found then.
        }
        config.cloud = switch_from(non_empty("HYPERVIEW_CLOUD").as_deref()); // WHAT: the cloud switch. WHY: read here, refused at start if it doesn't read
        if config.in_the_cloud() {
            config.tls = false; // WHAT: no certificate of its own. WHY: the web front on this machine ends HTTPS for the company's address; the server answers it alone, on this machine (crate::cloud)
        }
        if let Some(state) = non_empty("HYPERVIEW_CLOUD_UPDATE_STATE") {
            config.cloud_update_state = PathBuf::from(state); // WHAT: another folder for root's outcome. WHY: a rehearsal machine laid out differently
        }
        config
    }

    /// Whether this server runs in Excalibur's cloud. A value that didn't read counts as no here; the server refuses
    /// to start on it before anything asks (`run::serve`).
    #[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
    pub fn in_the_cloud(&self) -> bool {
        matches!(self.cloud, Ok(true)) // WHAT: on, and only on. WHY: the start refuses anything else before a request is served
    }

    #[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
    pub fn database(&self) -> PathBuf {
        self.data.join("hyperview.sqlite")
    }

    /// Drawings and chests, kept by the digest of their contents so the same
    /// file uploaded twice is stored once.
    #[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
    pub fn blobs(&self) -> PathBuf {
        self.data.join("files")
    }

    #[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
    pub fn releases(&self) -> PathBuf {
        self.data.join("releases")
    }
}

/// `HYPERVIEW_HTTPS_ONLY` read: `on` or `off` in any case, unset meaning off; anything else is `Err` with the value.
///
/// # Errors
///
/// The value itself, when it is neither `on` nor `off`.
pub fn https_only_from(value: Option<&str>) -> Result<bool, String> {
    switch_from(value) // WHAT: the one reading of an on/off switch. WHY: every security switch reads the same way
}

/// An on/off switch read: `on` or `off` in any case, unset meaning off; anything else is `Err` with the value.
///
/// # Errors
///
/// The value itself, when it is neither `on` nor `off`.
pub fn switch_from(value: Option<&str>) -> Result<bool, String> {
    match value.map(|v| v.trim().to_ascii_lowercase()) {
        None => Ok(false), // WHAT: not set. WHY: off, as every server before 0.7.0
        Some(v) if v == "on" => Ok(true),
        Some(v) if v == "off" => Ok(false),
        Some(v) => Err(v), // WHAT: "yes", "true", a typo. WHY: refused at start; a switch that guards connections is never guessed
    }
}

fn non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_with_nothing_configured_still_knows_where_to_listen() {
        let config = Config::default();
        assert_eq!(config.listen.port(), 8714);
        assert!(config.pin_version.is_none());
        // No browser may call it until somebody says which one, because the
        // clients are desktop programs and a wide-open origin list on a server
        // holding a company's drawings is nobody's idea of a default.
        assert_eq!(config.allow_origins, Vec::<String>::new()); // WHAT: no browser origin allowed. WHY: a failure shows which one was
        // And no maintenance channel until somebody sets a key for one.
        assert!(config.maintenance_key.is_none());
    }

    #[test]
    fn the_database_and_the_drawings_live_under_the_data_folder() {
        let config = Config {
            data: PathBuf::from("/srv/hyperview"),
            ..Config::default()
        };
        assert_eq!(config.database(), PathBuf::from("/srv/hyperview/hyperview.sqlite"));
        assert_eq!(config.blobs(), PathBuf::from("/srv/hyperview/files"));
    }
}
