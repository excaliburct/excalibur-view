//! Talking to a Hyperview server, without ever making the window wait.
//!
//! Everything here happens on its own thread and reports back through a
//! channel. A drawing set is sixty megabytes and a shop's network is a shop's
//! network; a viewer that stops painting while a file comes down is a viewer
//! somebody stops using.
//!
//! The whole thing is optional. Hyperview opens a drawing off a disk and saves
//! markups into it with no server anywhere, and a server that has gone away
//! mid-session costs the user nothing but the sync.

use std::path::PathBuf;
use std::time::Duration;
use std::sync::Arc;

use crossbeam_channel::{unbounded, Receiver, Sender};
use hub::update::{Channel, Release, UpdateOffer};
use hub::{Chest, Client, DrawingSet, Project, Session, Takeoff, User};

/// What the window asks for.
pub enum Ask {
    /// Check an address is a Hyperview server before anybody types a password
    /// into it, so a wrong address fails at the address.
    Check(String),
    /// Shout on the local network and see what answers. This is what saves an
    /// estimator having to find somebody who knows an IP address.
    Look,
    /// Set up a server nobody has set up yet, and be its administrator.
    Claim {
        base: String,
        setup: Box<hub::Setup>,
    },
    /// Make an account on somebody else's server with their join code.
    Join {
        base: String,
        join: Box<hub::Join>,
    },
    SignIn {
        base: String,
        email: String,
        password: String,
    },
    /// Sign in again with a token kept from last time.
    Resume {
        base: String,
        token: String,
        /// Where the same server answers from outside the shop, if it ever
        /// said. Tried only when the shop's own address does not answer.
        reachable_at: Option<String>,
    },
    SignOut,
    /// How this server can be reached from a jobsite, and turning it on or off.
    Remote,
    RemoteOn { token: String, hostname: String },
    RemoteOff,
    Projects,
    /// Everybody with an account on this server. Administrators only.
    People,
    /// Give somebody an account.
    AddPerson {
        name: String,
        email: String,
        password: String,
        role: hub::Role,
    },
    /// Change what somebody is allowed to do.
    ChangeRole {
        id: String,
        role: hub::Role,
    },
    /// Take somebody's account away.
    RemovePerson {
        id: String,
        name: String,
    },
    Sets(String),
    /// Fetch a drawing into the cache and open it.
    Open {
        set: String,
        name: String,
    },
    Takeoff(String),
    /// Send markups up, and bring down whatever has happened since.
    Sync {
        set: String,
        since: u64,
        /// Each one as (page, the annotation dictionary base64).
        sending: Vec<(usize, String)>,
        /// Each sheet's scale set here, as (page, its `/Measure` base64, or
        /// `None` when cleared).
        scales: Vec<(usize, Option<String>)>, // WHAT: scales to send. WHY: kept by the office, not one seat
        /// Asked by the clock rather than by somebody: a failure is written
        /// in the log, not put in front of anybody every few seconds.
        quiet: bool,
    },
    Chests,
    /// Pull a shared tool chest down beside the program.
    FetchChest {
        id: String,
        name: String,
    },
    /// What plugins the office hands out.
    Plugins,
    /// Pull one of the office's plugins down. It is checked when it is
    /// loaded, not here.
    FetchPlugin {
        id: String,
        name: String,
    },
    /// Hand a plugin file to the whole office. Administrators only.
    SharePlugin(PathBuf),
    /// Stop handing a plugin out. Administrators only.
    RemovePlugin(String),
    /// Have the server run one of the office's plugins, for a copy that
    /// doesn't run plugins itself.
    RunPlugin { id: String, input: Box<plugin_api::Input> }, // WHAT: the input boxed. WHY: it carries the run's context now, and boxed it keeps every other request this enum carries small.
    /// An administrator making a key for another system, such as FabWire.
    MakeIntegrationKey(String),
    /// An administrator making a sync key: for a program that only keeps its
    /// own projects in step with the server.
    MakeSyncKey(String), // WHAT: asks for a key of purpose "sync". WHY: the narrower key a syncing program should hold, which Studio could not make before.
    RevokeKey(String),
    /// Tell another program at this address whenever a takeoff changes.
    AddNotice(String),
    /// Send that address a test notice now.
    TestNotice(String),
    RemoveNotice(String),
    /// Make an assistant key for this computer and put Hyperview on the assistant
    /// app's list of connectors.
    ConnectAssistant { computer: String },
    /// Whether a newer version has been put where this program runs from
    /// while it was open — somebody double-clicked a newer download. Nothing
    /// is asked of any server.
    NoticeInstalled,
    CheckForUpdate {
        running: String,
        channel: Channel,
        /// Somebody pressed "Check for Updates" and is waiting to be told,
        /// whatever the answer is. Otherwise only news is news.
        asked: bool,
    },
    /// Start a project on the server.
    NewProject {
        number: String,
        name: String,
    },
    /// Put drawing sets from this computer on the server, in a project.
    UploadSets {
        project: String,
        files: Vec<PathBuf>,
    },
    /// Share a tool chest from this computer with the whole office.
    ShareChest(PathBuf),
    /// What an administrator looks after: the join code, updates and Fleet.
    Office,
    /// Where the office stands with Excalibur View Office.
    License,
    /// Add a license file to the office server. Administrators only.
    /// A copy of a drawing set to take off on, leaving the issued set clean.
    CopySet {
        set: String,
        name: String,
    },
    AddLicense(PathBuf),
    /// The same license, pasted rather than picked off the disk.
    AddLicenseText(String),
    /// Let Excalibur Fleet watch this server, handing it the key directly
    /// when Fleet runs on this computer.
    WatchWithFleet {
        name: String,
        base: String,
    },
    StopFleet,
    /// Throw the join code away and make a new one.
    NewJoinCode,
    /// One invitation made: (email, name, role).
    MakeInvite { email: String, name: String, role: String }, // WHAT: an invitation asked for. WHY: Studio, Office, Invitations
    /// One invitation thrown away, by its code.
    DropInvite(String), // WHAT: taken back. WHY: likewise
    /// How many days the join code lasts from now. 0 means forever.
    JoinCodeDays(u32),
    /// `stable` or `early`.
    UpdateChannel(String),
    ChangePassword {
        current: String,
        new: String,
    },
    Quit,
    /// A file that isn't a drawing: save a copy and open it with its program.
    OpenFile {
        file: String, // WHAT: the file's id. WHY: downloaded by it.
        name: String, // WHAT: its name. WHY: the copy keeps it, so the system knows its kind.
    },
    /// Say who sees one folder of a project. Administrators only.
    SetFolderRule {
        project: String, // WHAT: the project. WHY: the folder is one of its.
        folder: String, // WHAT: the folder. WHY: the one changed.
        see: hub::See, // WHAT: the new rule. WHY: sent.
    },
    /// Every group of people. Administrators only.
    Groups,
    /// Make a group.
    MakeGroup(String),
    /// Put somebody in a group, or take them out.
    ChangeGroup {
        group: String, // WHAT: the group's id. WHY: the one changed.
        person: String, // WHAT: the person's id. WHY: who.
        on: bool, // WHAT: in or out. WHY: one ask for both.
    },
    /// A drawing set's sign-off lines.
    SignOffs(String),
    /// How this computer stands on the office's device list, asked every
    /// 5 s while the waiting screen is open.
    Standing, // WHAT: GET /devices/me for the computer waiting. WHY: §3: the app checks every 5 s
    /// The person confirmed a new office server, by its pin.
    Confirmed { base: String, what: String }, // WHAT: the server's address and the pin confirmed. WHY: only that pin may take the known one's place
    /// The waiting screen closed without waiting longer.
    StopWaiting, // WHAT: forget what was waiting to be done. WHY: the person gave up
    /// The office's computers, for an admin.
    Computers, // WHAT: GET /devices. WHY: Studio → Office → Computers
    /// An admin's answer for one computer.
    Computer {
        id: String, // WHAT: the device id. WHY: which computer
        change: ComputerChange, // WHAT: what to do. WHY: one ask for each button
        name: String, // WHAT: how it is named. WHY: the sentence afterwards
    },
    /// The jobs on this person's tablet.
    TabletJobs, // WHAT: GET /tablet. WHY: the tablet's job list
    /// One job's manifest, as this person's tablet shows it.
    Tablet(String), // WHAT: GET /projects/{id}/tablet. WHY: the job home and its sections
    /// A ticket box signed on the tablet; the job's manifest is read again after.
    TabletSign {
        project: String, // WHAT: the job. WHY: its manifest comes back with the box signed
        id: String, // WHAT: the sign-off line. WHY: what's signed: the existing line Fabwire asked for
        name: String, // WHAT: the name the signer typed. WHY: printed in the box
        strokes: Vec<Vec<[f64; 2]>>, // WHAT: the signature, in the pad's units. WHY: kept by the server
    },
    /// A person signs a line; the set's lines are read again after.
    Sign {
        set: String, // WHAT: the set the line is on. WHY: its lines come back.
        id: String, // WHAT: the line. WHY: what's signed.
        name: String, // WHAT: the name written. WHY: printed on the form.
        strokes: Vec<Vec<[f64; 2]>>, // WHAT: the signature, in the pad's units. WHY: kept by the server.
    },
}

/// What an admin can do to a computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputerChange {
    Approve, // WHAT: let it in. WHY: [Approve]
    ApproveAsAdmin, // WHAT: let it in as an admin. WHY: [Approve as admin]
    Refuse, // WHAT: turn it down. WHY: [Refuse]
    Remove, // WHAT: take it off. WHY: [Remove]
    MakeAdmin, // WHAT: make it an admin. WHY: [Make admin]
    UnmakeAdmin, // WHAT: no longer an admin. WHY: [Unmake admin]
}

/// What comes back.
pub enum Told {
    /// This computer has asked to be let in and waits for an admin.
    Waiting { device: String }, // WHAT: its device id. WHY: the waiting screen opens
    /// A new office server the person must confirm before this computer connects.
    Confirm { base: String, what: String, words: String }, // WHAT: the server, the pin it showed, and the words with both short pins. WHY: never re-pinned quietly
    /// How this computer stands now.
    Standing(hub::device::Me), // WHAT: its state. WHY: the waiting screen closes once approved, or says it was refused
    /// The office's computers, or `None` when this computer isn't an admin's.
    Computers { list: Option<Vec<hub::device::Info>>, note: Option<String> }, // WHAT: the list and what was just done. WHY: Studio → Office → Computers
    /// A drawing set was copied to take off on.
    Copied {
        /// What the set it came from is called.
        name: String,
        copy: Box<hub::DrawingSet>,
    },
    /// The address is a server, and this is what it calls itself.
    Found {
        base: String,
        name: String,
        version: String,
        /// Where the same server answers from outside the shop, when it has
        /// turned remote access on and checked that the address works.
        reachable_at: Option<String>,
        /// False on a server nobody has set up yet, which is the one to offer
        /// to set up rather than to ask somebody to sign in to.
        claimed: bool,
        /// How somebody without an account gets one: code, open or closed.
        joining: String,
    },
    /// What answered on the local network.
    Servers(Vec<hub::discover::Found>),
    /// A server has been set up, and this is the code for everybody else.
    Claimed {
        base: String,
        company: String,
        join_code: String,
    },
    /// Markups reached the server, but reading the set back afterwards did
    /// not. The push happened, so the window has to be told which names went
    /// -- otherwise the next sync sends them a second time and the server
    /// ends up holding two of each.
    Pushed {
        set: String,
        sent: Vec<String>,
    },
    SignedIn(Box<Session>),
    SignedOut,
    /// A kept sign-in couldn't be checked because the server didn't answer
    /// (off, asleep, or a tunnel still reconnecting). The sign-in is kept and
    /// the window tries again a little later.
    Unreachable { why: String, retry: bool }, // WHAT: what got in the way, in words, and whether to try again by itself. WHY: an iPad reopening before its VPN is back must not lose its server and sign-in; only a pinned server is retried (security review L1)
    /// A kept sign-in would have gone to a server this computer holds no
    /// pin for, so it wasn't sent: the person signs in again, which links it.
    SignInAgain { why: String }, // WHAT: the reason, in words. WHY: security review L1: no kept token over a connection first trusted on the way
    /// The office server's device gate turned this computer away although
    /// it was let in: the server needs a newer Excalibur View.
    TurnedAway { why: String }, // WHAT: the server's words. WHY: 0.7.2: the panel offers "Update Excalibur View" right there, not only "Not connected"
    /// What the server says about reaching it from outside the shop.
    RemoteIs(Box<hub::Remote>),
    Projects(Vec<Project>),
    /// Everybody with an account here.
    People(Vec<hub::User>),
    /// What just happened to somebody's account, and the list as it stands
    /// afterwards -- sent together, so there is never a moment where the
    /// screen says somebody was removed and still shows their row.
    PeopleChanged {
        people: Vec<hub::User>,
        said: String,
    },
    Sets(Vec<DrawingSet>),
    /// The drawing is on this machine and ready to open.
    Downloaded {
        set: String,
        path: PathBuf,
        /// It was already here, so nothing came down the wire.
        cached: bool,
    },
    Progress {
        what: String,
    },
    Takeoff(Box<Takeoff>),
    /// What the server had, and where this machine is now up to.
    Synced {
        set: String,
        revision: u64,
        /// (name, page, dictionary base64, removed)
        markups: Vec<(String, usize, String, bool)>,
        /// Names this machine just sent, so it does not send them again.
        sent: Vec<String>,
        /// The scale the server keeps on each sheet a person ever set one
        /// on, as (page, its `/Measure` base64 or `None` when cleared, the
        /// revision it was set or cleared at).
        scales: Vec<(usize, Option<String>, u64)>, // WHAT: the office's scales and clears. WHY: applied here, so a scale set or cleared on any seat is on this one
    },
    /// Scales that couldn't be sent, to send with the next sync.
    ScalesUnsent {
        set: String, // WHAT: the drawing set. WHY: the tab they belong to
        scales: Vec<(usize, Option<String>)>, // WHAT: what wasn't sent. WHY: tried again, never dropped
    },
    Chests(Vec<Chest>),
    ChestFetched {
        name: String,
        path: PathBuf,
    },
    Plugins(Vec<hub::PluginInfo>),
    PluginFetched {
        name: String,
    },
    /// Said once a plugin has gone to or come off the office's list.
    PluginShared(String),
    /// What a plugin the server ran for this copy found.
    PluginRan(Result<plugin_api::Output, String>),
    Update(Box<UpdateOffer>),
    /// The join code, how the server is keeping up to date, and Fleet.
    Office(Box<Office>),
    /// A notice address was made; its secret is in it, this once.
    NoticeMade(Box<hub::ChangeNotice>),
    /// How a test notice went.
    NoticeTested(String),
    /// Where the office stands with its license. `None` from a server that
    /// is older than licensing. `added` when a file was just added.
    License {
        standing: Option<Box<hub::license::Standing>>,
        added: bool,
    },
    /// The Office Server's parts, as the server last said.
    Parts(Vec<hub::OfficePart>),
    /// Fleet has been let in. `key` is set only when there was no Fleet on
    /// this computer to hand it to, so somebody has to be told it.
    FleetWatching {
        note: String,
        key: Option<String>,
    },
    PasswordChanged,
    /// A newer version has been checked and put in place. It takes over the
    /// next time the program is opened.
    UpdateReady(String),
    /// A newer version was offered and not installed, and why.
    UpdateRefused(String),
    /// A key for another system, made: shown once, here, and never again.
    IntegrationKey(Box<hub::ApiKey>),
    /// An invitation made: its code shown until it is put away.
    InviteMade(Box<hub::Invitation>), // WHAT: the new invitation. WHY: the administrator copies its code
    /// The assistant app has been told about Hyperview. The sentence to show.
    AssistantConnected(String),
    /// A sync of this set did not go through. Only said when it was asked
    /// quietly; otherwise it arrives as `Trouble`.
    SyncFailed(String),
    /// A set's sign-off lines, as the server has them.
    SignOffs {
        set: String, // WHAT: the set. WHY: matched to the open drawing.
        lines: Vec<hub::SignOff>, // WHAT: its lines. WHY: the list.
    },
    /// Signing didn't go through, and why.
    SignFailed(String),
    /// The jobs on this person's tablet.
    TabletJobs(Vec<hub::tablet::TabletJob>), // WHAT: the list. WHY: the job list screen
    /// This server has no tablet routes (older than 0.8.0).
    TabletUnsupported, // WHAT: GET /tablet not found. WHY: the desktop layout is kept rather than an empty tablet
    /// One job's manifest.
    TabletJob(Box<hub::tablet::TabletView>), // WHAT: the job as their tablet shows it. WHY: the job home and sections
    /// Asking about the tablet didn't work, in words.
    TabletTrouble(String), // WHAT: why. WHY: said plainly, never failing quietly
    /// A box signed on the tablet, and the job read again.
    TabletSigned(Box<hub::tablet::TabletView>), // WHAT: the job after signing. WHY: the Delivered screen shows what the server has
    /// Signing on the tablet didn't go through, and why.
    TabletSignFailed(String), // WHAT: why. WHY: the pad stays open to try again
    /// The answer to somebody pressing "Check for Updates" when there is
    /// nothing to install: up to date, held, still coming, or unreachable.
    UpdateNote(String),
    /// Something did not work. Already a sentence somebody can act on.
    Trouble(String),
    /// A project's folders and its files that aren't drawings, for the Studio.
    Folders {
        project: String, // WHAT: whose. WHY: a late answer for another project is ignored.
        folders: Vec<hub::FolderInfo>, // WHAT: every folder this person sees, empty ones too. WHY: shown.
        files: Vec<hub::ProjectFile>, // WHAT: the files in them. WHY: shown after the drawings.
    },
    /// Every group of people. Administrators only.
    Groups(Vec<hub::Group>),
    /// A copy of a file saved, ready to open with its own program.
    FileReady {
        path: PathBuf, // WHAT: where the copy is. WHY: handed to the system.
        name: String, // WHAT: what it is called. WHY: said.
    },
    /// A sentence for the status line.
    Said(String),
}

/// What an administrator looks after, in one answer.
pub struct Office {
    pub joining: hub::Joining,
    pub updates: hub::UpdateSettings,
    pub fleet: hub::FleetAccess,
    pub keys: Vec<hub::ApiKey>,
    /// Where the office tells other programs a takeoff changed.
    pub notices: Vec<hub::ChangeNotice>,
    /// The invitations not used yet.
    pub invites: Vec<hub::Invitation>, // WHAT: as the server lists them. WHY: the Office panel shows them
}

pub struct Link {
    pub to: Sender<Ask>,
    pub from: Receiver<Told>,
}

/// Where downloaded drawings are kept. Named by their digest, so opening the
/// same set on Tuesday costs nothing.
pub fn cache_folder() -> PathBuf {
    directories::ProjectDirs::from("com", "Excalibur", "Hyperview")
        .map(|d| d.cache_dir().join("drawings"))
        .unwrap_or_else(|| std::env::temp_dir().join("hyperview-drawings"))
}

/// Where a shared tool chest lands: the `profiles` folder the program already
/// reads at start-up, so one pulled from the server behaves exactly like one
/// somebody copied in by hand.
pub fn profiles_folder() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("profiles")))
        .unwrap_or_else(|| PathBuf::from("profiles"))
}

/// The pins of the office servers this computer has connected to over HTTPS
/// (`hub::secure`), kept in the program's own settings folder.
fn pin_book() -> hub::secure::PinBook {
    let folder = directories::ProjectDirs::from("com", "Excalibur", "Hyperview").map_or_else(|| PathBuf::from("."), |d| d.config_dir().to_path_buf()); // WHAT: the settings folder. WHY: the pins outlive the program, like its other settings
    hub::secure::PinBook::at(folder.join("server-pins.json"))
}

/// This computer's device key for View, made on first run and kept in the
/// program's local data folder (`AppData\Local` on Windows; DPAPI there, a
/// 0600 file elsewhere), never the roaming one, so it never follows a
/// roaming profile to another computer. A key kept by an earlier build in the
/// roaming settings folder is moved across once. `None` when it can't be
/// read, said once in the log.
fn device() -> Option<std::sync::Arc<hub::device::Signer>> {
    static KEY: std::sync::OnceLock<Option<std::sync::Arc<hub::device::Signer>>> = std::sync::OnceLock::new(); // WHAT: read once. WHY: the same key for the life of the program
    KEY.get_or_init(|| {
        let dirs = directories::ProjectDirs::from("com", "Excalibur", "Hyperview"); // WHAT: the program's folders. WHY: the key's place, and where an earlier build kept it
        let folder = dirs.as_ref().map_or_else(|| PathBuf::from("."), |d| d.data_local_dir().to_path_buf()); // WHAT: the local data folder. WHY: audit: a device key belongs to this computer, never a roaming profile
        if let Some(roaming) = dirs.as_ref().map(|d| d.config_dir().to_path_buf()).filter(|r| *r != folder) {
            match move_key_once(&roaming, &folder) {
                Ok(true) => eprintln!("this computer's office server key was moved from {} to {}, so it no longer roams", roaming.display(), folder.display()), // WHAT: said in the log. WHY: the audit asked that the move be noted
                Ok(false) => {} // WHAT: nothing to move. WHY: a new computer, or moved before
                Err(why) => eprintln!("this computer's office server key couldn't be moved from {} ({why}); it stays where it is and a new one is not made over it", roaming.display()), // WHAT: said. WHY: never a quiet second key
            }
        }
        match hub::keystore::load_or_make(&folder) {
            Ok(key) => Some(std::sync::Arc::new(hub::device::Signer::new(key))), // WHAT: the signer. WHY: every request is signed
            Err(why) => {
                eprintln!("this computer's office server key: {why}"); // WHAT: said. WHY: a computer without its key can't be let in
                None
            }
        }
    })
    .clone()
}

/// Moves the device key from `from` to `to` once: only when `from` has one
/// and `to` has none, and never over a key already there. Whether it moved.
///
/// # Errors
///
/// When a key at `from` couldn't be moved.
fn move_key_once(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<bool> {
    let (old, new) = (from.join(hub::keystore::FILE), to.join(hub::keystore::FILE)); // WHAT: the two places. WHY: the same file name in both
    if std::fs::symlink_metadata(&new).is_ok() || std::fs::symlink_metadata(&old).is_err() {
        return Ok(false); // WHAT: a key here already, or none there. WHY: never replaced; nothing to move
    }
    std::fs::create_dir_all(to)?; // WHAT: the local folder. WHY: it may not exist yet
    match std::fs::hard_link(&old, &new) {
        Ok(()) => {} // WHAT: named in the new place, whole. WHY: a link never replaces a file there
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false), // WHAT: a key appeared there meanwhile. WHY: kept; the old one is left alone
        Err(_) => {
            let bytes = std::fs::read(&old)?; // WHAT: the sealed key. WHY: copied where a link can't be made
            let mut options = std::fs::OpenOptions::new(); // WHAT: how the copy is opened. WHY: new, and private from the start
            options.write(true).create_new(true); // WHAT: a new file only. WHY: never over a key there
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600); // WHAT: owner only. WHY: as the key store makes it
            }
            let mut file = options.open(&new)?; // WHAT: made. WHY: AlreadyExists if a key appeared there
            if let Err(e) = std::io::Write::write_all(&mut file, &bytes).and_then(|()| file.sync_all()) {
                drop(file); // WHAT: closed. WHY: removed next
                let _ = std::fs::remove_file(&new); // WHAT: the half copy gone. WHY: never a damaged key in the new place
                return Err(e);
            }
        }
    }
    std::fs::remove_file(&old)?; // WHAT: the roaming copy gone. WHY: the key no longer follows the profile
    Ok(true)
}

/// A client for `base`: the server's HTTPS by its pin when it offers HTTPS,
/// as before when it is an older server this computer never pinned; the pin
/// shared with the other Excalibur apps on this computer; every request
/// signed by this computer's device key.
fn open(base: &str) -> Result<Client, hub::client::Trouble> {
    open_as(base, false) // WHAT: a first contact allowed. WHY: signing in, joining or setting up is how a server gets linked
}

/// [`open`], refusing a first contact when `kept_sign_in` is set: a kept
/// token only ever goes to a server this computer already holds a pin for.
fn open_as(base: &str, kept_sign_in: bool) -> Result<Client, hub::client::Trouble> {
    let shared = hub::office::shared_file(); // WHAT: the office.json every app shares. WHY: §2.3
    let pin = confirmed(base); // WHAT: the new server's pin the person confirmed for this address, if any. WHY: only that very pin may take the place of the one this computer knows
    let also = hub::secure::Also { shared: shared.as_deref(), office_keys: crate::trust::OFFICE_KEYS, confirmed: pin.as_deref(), no_first_contact: kept_sign_in }; // WHAT: the shared file, the office keys, and the confirmed pin. WHY: guards 5 and 6, and the client review
    let client = hub::secure::open_with(base, &pin_book(), also)?; // WHAT: moved to HTTPS and kept there. WHY: sign-ins and drawings encrypted on the office network
    Ok(match device() {
        Some(key) => client.with_device(key), // WHAT: signed. WHY: §4
        None => client,
    })
}

/// The new servers the person confirmed this run: address to pin.
fn confirmations() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static SAID: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new(); // WHAT: kept for this run only. WHY: a new server is confirmed again each time the program starts
    SAID.get_or_init(Default::default)
}

/// The pin the person confirmed for `base` this run, if any.
fn confirmed(base: &str) -> Option<String> {
    confirmations().lock().ok().and_then(|said| said.get(base).cloned()) // WHAT: looked up. WHY: a poisoned lock confirms nothing
}

/// A failure to connect, as the window is told it: something to confirm,
/// with its words, or the trouble itself.
fn refusal(base: &str, e: hub::client::Trouble) -> Told {
    match e {
        hub::client::Trouble::NewServer { seen, message } => Told::Confirm { base: base.to_string(), what: seen, words: message }, // WHAT: a question for the person, with the pin they would confirm. WHY: they decide, both short pins in front of them
        other => Told::Trouble(other.to_string()), // WHAT: the trouble. WHY: said as always
    }
}

/// Whether this computer may go on, as the office's device list says.
enum Admission {
    In, // WHAT: approved, or a server without a device list. WHY: carry on
    Waiting(String), // WHAT: waiting for an admin, with its id. WHY: the waiting screen
    Outside, // WHAT: asked from outside the office. WHY: a join code or invitation is the way in from there
}

/// Whether this computer is on the office's list, and if not, asks to be
/// let in (the session the client holds goes with it, so a seat signed in
/// before 0.7.0 comes over approved). A computer already listed asks how it
/// stands instead of asking again: every ask is counted by the server.
fn admitted(client: &Client) -> Result<Admission, Stop> {
    if client.device().is_none() {
        return Ok(Admission::In); // WHAT: no key. WHY: the server says no itself if it needs one
    }
    match client.device_me() {
        Ok(me) => return standing(&me, client.device().map(|d| d.key().id()).unwrap_or_default()), // WHAT: already on the list. WHY: answered as it stands
        Err(hub::client::Trouble::Refused(p)) if p.error == "device_unknown" => {} // WHAT: not on the list. WHY: ask below
        Err(hub::client::Trouble::Refused(p)) if p.error == "not_found" || p.error == "http_error" => return Ok(Admission::In), // WHAT: an older server. WHY: nothing to ask
        Err(e) => return Err(Stop::from(e)), // WHAT: refused, or not reached. WHY: told apart, so a resume keeps its sign-in when the server just didn't answer
    }
    match client.ask_to_be_let_in("view", &hub::device::os_user()) {
        Ok(None) => Ok(Admission::In), // WHAT: an older server. WHY: nothing to ask
        Ok(Some(answer)) => standing(&hub::device::Me { state: answer.state, ..hub::device::Me::default() }, answer.device_id), // WHAT: how the ask came out. WHY: the same words as /devices/me
        Err(hub::client::Trouble::Refused(p)) if p.error == "not_on_the_office_network" => Ok(Admission::Outside), // WHAT: from outside. WHY: told apart
        Err(e) => Err(Stop::from(e)), // WHAT: refused, or not reached. WHY: likewise
    }
}

/// Why this computer can't go on with the server just now.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Unreachable(String), // WHAT: the server didn't answer, or the connection dropped. WHY: worth trying again later; a kept sign-in is kept
    Said(String), // WHAT: the server answered and said no. WHY: a person has to act on it
}

impl From<hub::client::Trouble> for Stop {
    fn from(e: hub::client::Trouble) -> Stop {
        match e {
            hub::client::Trouble::Unreachable(_) => Stop::Unreachable(e.to_string()), // WHAT: not reached. WHY: nothing was said, so nothing is decided
            other => Stop::Said(other.to_string()), // WHAT: an answer. WHY: said as always
        }
    }
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Unreachable(why) | Stop::Said(why) => f.write_str(why), // WHAT: the words alone. WHY: the window shows them as before
        }
    }
}

/// What a device's state means for carrying on.
fn standing(me: &hub::device::Me, id: String) -> Result<Admission, Stop> {
    match me.state.as_str() {
        "approved" => Ok(Admission::In), // WHAT: let in. WHY: carry on
        "waiting" => Ok(Admission::Waiting(id)), // WHAT: waiting. WHY: an admin decides
        "refused" => Err(Stop::Said("An admin turned this computer away. Ask them to approve it in Studio, Office, Computers.".into())), // WHAT: said plainly. WHY: only an admin brings it back
        _ => Err(Stop::Said("This computer was taken off the office's list. Ask an admin to approve it again in Studio, Office, Computers.".into())), // WHAT: removed. WHY: likewise
    }
}

/// Whether a failed `/me` means the kept sign-in itself is no good: a 401.
/// The server answers a bad, expired or signed-out token with 401
/// `unauthorised`, and a bare 401 is read as the same word. A 403 is not
/// taken as this: the server never answers `/me` with one for a token, and a
/// 403 from something in between (a VPN's or a tunnel's own gate) says
/// nothing about the sign-in.
fn token_rejected(e: &hub::client::Trouble) -> bool {
    matches!(e, hub::client::Trouble::Refused(p) if p.error == "unauthorised") // WHAT: 401 only. WHY: only then is the kept sign-in forgotten
}

/// How a resume with a kept sign-in went, address by address.
#[derive(Debug, Default)]
struct Resuming {
    rejected: bool, // WHAT: a server said the token is no good. WHY: the only failure that forgets the sign-in
    refused: Option<String>, // WHAT: a server that answered but couldn't be trusted, or empty while waiting for approval. WHY: said, rather than signing the person out quietly
    unreachable: Option<String>, // WHAT: why the last address didn't answer. WHY: said while the window tries again
    first_contact: Option<String>, // WHAT: the kept sign-in would have gone to a server this computer holds no pin for. WHY: security review L1: the person signs in instead
    pinned: bool, // WHAT: the shop's server is held to a pin, or checked by its certificate authority (https). WHY: security review L1: only then is a kept sign-in tried again by itself
    turned_away: Option<String>, // WHAT: the device gate's words, when it refused a computer it had let in. WHY: 0.7.2: updating is the way back, so it is offered
}

impl Resuming {
    /// An address that couldn't be opened. True when nothing else may be
    /// tried with the sign-in.
    fn open_failed(&mut self, e: hub::client::Trouble, pinned_base: bool) -> bool {
        match e {
            hub::client::Trouble::Refused(p) if p.error == hub::secure::FIRST_CONTACT => {
                self.first_contact = Some(p.message); // WHAT: never sent. WHY: no kept token over a connection first trusted on the way
                true
            }
            e @ hub::client::Trouble::Refused(_) => {
                self.refused = Some(e.to_string()); // WHAT: a changed certificate, or not the office server. WHY: never connected to
                false
            }
            e @ hub::client::Trouble::Unreachable(_) if pinned_base => {
                self.unreachable = Some(e.to_string()); // WHAT: the pinned server didn't answer at all (a changed certificate comes as Refused, above). WHY: tried again later; nothing else is tried with the sign-in
                true
            }
            e if pinned_base => {
                self.refused = Some(e.to_string()); // WHAT: the pinned server didn't answer safely. WHY: said, and nothing else is tried with the sign-in
                true
            }
            e @ (hub::client::Trouble::NewServer { .. } | hub::client::Trouble::Mismatch { .. }) => {
                self.refused = Some(e.to_string()); // WHAT: another server, or one this build can't talk to. WHY: trying again changes nothing; a person decides
                false
            }
            e => {
                self.unreachable = Some(e.to_string()); // WHAT: not reachable this way. WHY: the next address is tried, and later all of them again
                false
            }
        }
    }

    /// The device check failed.
    fn not_admitted(&mut self, e: Stop) {
        match e {
            Stop::Unreachable(why) => self.unreachable = Some(why), // WHAT: not reached. WHY: tried again later
            Stop::Said(why) => self.refused = Some(why), // WHAT: said. WHY: a person can act on it
        }
    }

    /// `/me` failed. True when nothing else may be tried with the sign-in.
    fn me_failed(&mut self, e: &hub::client::Trouble) -> bool {
        if token_rejected(e) {
            self.rejected = true; // WHAT: the token is no good. WHY: a real sign-out; it is forgotten
            return true;
        }
        if let hub::client::Trouble::Refused(p) = e {
            if p.error == "device_unknown" {
                self.turned_away = Some(p.message.clone()); // WHAT: the gate's words. WHY: the server let this computer in and still won't take its requests, so this copy is too old for it
                return true; // WHAT: nothing else tried. WHY: another address is the same server
            }
        }
        self.unreachable = Some(e.to_string()); // WHAT: a dropped connection, a 5xx, or a gate in between. WHY: the token wasn't refused, so it is kept and tried again
        false
    }

    /// What the window is told when no address let the sign-in back in, or
    /// `None` while the waiting screen is open.
    fn told(self) -> Option<Told> {
        if self.rejected {
            return Some(Told::SignedOut); // WHAT: forgotten. WHY: the server said the sign-in is over
        }
        if let Some(why) = self.first_contact {
            return Some(Told::SignInAgain { why }); // WHAT: the sign-in window. WHY: linking a server is the person's step, never a kept token's
        }
        if let Some(why) = self.turned_away {
            return Some(Told::TurnedAway { why }); // WHAT: the gate's words, with the update offered. WHY: 0.7.2; the kept sign-in stays, for after the update
        }
        match self.refused {
            Some(why) if why.is_empty() => None, // WHAT: waiting. WHY: the waiting screen is open
            Some(why) => Some(Told::Trouble(why)), // WHAT: the reason. WHY: a person can act on it
            None => Some(Told::Unreachable { why: self.unreachable.unwrap_or_else(|| "nothing answered".into()), retry: self.pinned }), // WHAT: kept, and tried again when pinned. WHY: not reaching a server is never a sign-out; only a pinned server is retried by itself
        }
    }
}

/// Whether a kept sign-in to `base` is tried again by itself: when the
/// server is held to a pin, or its address is https, checked by its
/// certificate authority. A plain-http server with no pin never is.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn retries_by_itself(base: &str, pinned: bool) -> bool {
    pinned || base.trim().to_ascii_lowercase().starts_with("https://") // WHAT: pinned, or https. WHY: security review L1: never a connection that could be trusted on first sight
}

/// How long to wait before trying a kept sign-in again, after `tries`
/// failed tries: 5 s, then doubling, never more than 5 minutes.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn resume_wait(tries: u32) -> std::time::Duration {
    let seconds = 5u64.saturating_mul(1u64 << tries.saturating_sub(1).min(10)); // WHAT: 5, 10, 20, 40... WHY: quick while a tunnel reconnects, gentle after
    std::time::Duration::from_secs(seconds.min(300)) // WHAT: at most 5 minutes. WHY: a seat offline for hours still comes back by itself soon after the network does
}

/// `wait` plus up to a fifth more, from `random`.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn with_jitter(wait: std::time::Duration, random: u64) -> std::time::Duration {
    let spread = u64::try_from(wait.as_millis() / 5).unwrap_or(u64::MAX); // WHAT: a fifth of the wait, in milliseconds. WHY: enough to spread seats out, not enough to keep anybody waiting
    wait + std::time::Duration::from_millis(random % spread.saturating_add(1)) // WHAT: the wait, nudged. WHY: security review L5: a whole office whose VPN comes back at once doesn't knock in step
}

/// A random number, from the standard library's own randomly keyed hasher.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish() // WHAT: a fresh random key's hash of nothing. WHY: jitter needs no more than this, and no new dependency
}

/// Every computer, said to the panel, with what was just done.
fn computers_now(client: &Client, told: &Sender<Told>, note: Option<String>) {
    let list = client.devices().ok(); // WHAT: the list, or none for a computer that isn't an admin's. WHY: the section shows only for admins
    let _ = told.send(Told::Computers { list, note });
}

/// Starts the worker.
pub fn start(repaint: egui::Context) -> Link {
    let (to_worker, asks) = unbounded::<Ask>();
    let (told, from_worker) = unbounded::<Told>();

    let again = to_worker.clone(); // WHAT: the worker's own inbox. WHY: what waited for approval is asked again once approved
    std::thread::Builder::new()
        .name("hyperview-server".into())
        .spawn(move || {
            let mut client: Option<Client> = None;
            let mut waiting: Option<(String, Ask)> = None; // WHAT: the server and what this computer was doing when it was told to wait. WHY: done once an admin approves
            let mut last_kept_look: Option<std::time::Instant> = None; // WHAT: when the kept drawings were last checked. WHY: every few minutes, not on every ask.
            let mut kept_for: Option<String> = None; // WHAT: the sign-in they were checked for. WHY: a new sign-in checks at once.
            let say = |told: &Sender<Told>, message: Told| {
                let _ = told.send(message);
                repaint.request_repaint();
            };

            while let Ok(ask) = asks.recv() {
                match ask {
                    Ask::Quit => break,

                    Ask::Check(base) => {
                        let probe = Client::new(&base);
                        match probe.health() {
                            Ok(health) => say(
                                &told,
                                Told::Found {
                                    base,
                                    name: health.name,
                                    version: health.version,
                                    claimed: health.claimed,
                                    joining: health.joining,
                                    reachable_at: health.reachable_at,
                                },
                            ),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        }
                    }

                    Ask::Look => {
                        // Two and a half seconds. Long enough for a machine
                        // that was asleep to wake its network card up, short
                        // enough that nobody wonders whether they clicked it.
                        let found = hub::discover::look(Duration::from_millis(2500));
                        say(&told, Told::Servers(found));
                    }

                    Ask::Claim { base, setup } => {
                        let mut fresh = match open(&base) {
                            Ok(c) => c,
                            Err(e) => {
                                say(&told, refusal(&base, e)); // WHAT: why it can't connect safely, or what the person must confirm first. WHY: a changed certificate is never connected to
                                continue;
                            }
                        };
                        match admitted(&fresh) {
                            Ok(Admission::Waiting(device)) => {
                                waiting = Some((base.clone(), Ask::Claim { base: base.clone(), setup: setup.clone() })); // WHAT: kept. WHY: set up once approved
                                say(&told, Told::Waiting { device });
                                continue;
                            }
                            Err(e) => {
                                say(&told, Told::Trouble(e.to_string())); // WHAT: the reason, in words. WHY: said as always
                                continue;
                            }
                            Ok(_) => {} // WHAT: let in. WHY: carry on
                        }
                        match fresh.claim(&setup) {
                            Ok(claimed) => {
                                let session = claimed.session.clone();
                                client = Some(fresh);
                                say(
                                    &told,
                                    Told::Claimed {
                                        base,
                                        company: claimed.company,
                                        join_code: claimed.join_code,
                                    },
                                );
                                say(&told, Told::SignedIn(Box::new(session)));
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        }
                    }

                    Ask::Join { base, join } => {
                        let mut fresh = match open(&base) {
                            Ok(c) => c,
                            Err(e) => {
                                say(&told, refusal(&base, e)); // WHAT: why it can't connect safely, or what the person must confirm first. WHY: a changed certificate is never connected to
                                continue;
                            }
                        };
                        let outside = match admitted(&fresh) {
                            Ok(Admission::Waiting(device)) => {
                                waiting = Some((base.clone(), Ask::Join { base: base.clone(), join: join.clone() })); // WHAT: kept. WHY: joined once approved
                                say(&told, Told::Waiting { device });
                                continue;
                            }
                            Err(e) => {
                                say(&told, Told::Trouble(e.to_string())); // WHAT: the reason, in words. WHY: said as always
                                continue;
                            }
                            Ok(Admission::Outside) => true, // WHAT: from outside. WHY: the join admits the computer too
                            Ok(Admission::In) => false,
                        };
                        let joined = if outside {
                            fresh.device_ask("view", &join.name).and_then(|ask| fresh.join_with_device(&join, &ask)) // WHAT: the join carrying this computer's request. WHY: §5
                        } else {
                            fresh.join(&join)
                        };
                        match joined {
                            Ok(session) => {
                                client = Some(fresh);
                                say(&told, Told::SignedIn(Box::new(session)));
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        }
                    }

                    Ask::SignIn {
                        base,
                        email,
                        password,
                    } => {
                        let mut fresh = match open(&base) {
                            Ok(c) => c,
                            Err(e) => {
                                say(&told, refusal(&base, e)); // WHAT: why it can't connect safely, or what the person must confirm first. WHY: a changed certificate is never connected to
                                continue;
                            }
                        };
                        match admitted(&fresh) {
                            Ok(Admission::Waiting(device)) => {
                                if let Ok(session) = fresh.sign_in(&email, &password) {
                                    if matches!(admitted(&fresh), Ok(Admission::In)) {
                                        client = Some(fresh); // WHAT: signed in. WHY: below, as any sign-in
                                        say(&told, Told::SignedIn(Box::new(session))); // WHAT: told. WHY: the window carries on
                                        continue;
                                    }
                                } // WHAT: the sign-in tried once while waiting. WHY: 0.7.2: during an office's upgrade grace an account it had before approves this computer by signing in (docs/OFFICE-ENROLLMENT.md §3a); otherwise the server refuses it and this waits as before
                                waiting = Some((base.clone(), Ask::SignIn { base: base.clone(), email: email.clone(), password: password.clone() })); // WHAT: kept. WHY: signed in once approved
                                say(&told, Told::Waiting { device });
                                continue;
                            }
                            Err(e) => {
                                say(&told, Told::Trouble(e.to_string())); // WHAT: the reason, in words. WHY: said as always
                                continue;
                            }
                            Ok(_) => {} // WHAT: let in, or outside where the server decides. WHY: carry on
                        }
                        match fresh.sign_in(&email, &password) {
                            Ok(session) => {
                                client = Some(fresh);
                                say(&told, Told::SignedIn(Box::new(session)));
                            }
                            Err(hub::client::Trouble::Refused(p)) if p.error == "device_unknown" => say(&told, Told::TurnedAway { why: p.message }), // WHAT: the gate refused a computer it let in. WHY: 0.7.2: this copy is too old for the server, so the update is offered
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        }
                    }

                    Ask::Resume { base, token, reachable_at } => {
                        // The shop's own address first, always: it is faster,
                        // it is on their own network, and the drawings never
                        // leave the building. The public one is what a truck
                        // falls back to, not what an office uses.
                        let mut tried = vec![base.clone()];
                        let pinned = hub::secure::is_pinned(&base, &pin_book()); // WHAT: whether the shop's server is held to a certificate. WHY: then the sign-in goes nowhere else if it fails
                        if let Some(outside) = reachable_at {
                            let outside = if outside.contains("://") {
                                outside
                            } else {
                                format!("https://{outside}")
                            };
                            if outside != base && outside.to_ascii_lowercase().starts_with("https://") && !pinned {
                                tried.push(outside); // WHAT: the tunnel's address, https only. WHY: a token never goes anywhere unencrypted, and never in place of a pinned server
                            }
                        }
                        let mut resumed = None;
                        let mut went = Resuming { pinned: retries_by_itself(&base, pinned), ..Resuming::default() }; // WHAT: how each address answered, and whether a pinned or https server may be retried by itself. WHY: only a 401 forgets the sign-in; not answering never does
                        for address in &tried {
                            let fresh = match open_as(address, true) {
                                Ok(c) => c.with_token(&token),
                                Err(e) => {
                                    if went.open_failed(e, pinned && address == &base) {
                                        break; // WHAT: stop. WHY: a pinned server's sign-in is tried nowhere else
                                    }
                                    continue; // WHAT: the next address. WHY: it may answer where this one didn't
                                }
                            };
                            match admitted(&fresh) {
                                Ok(Admission::Waiting(device)) => {
                                    waiting = Some((base.clone(), Ask::Resume { base: base.clone(), token: token.clone(), reachable_at: None })); // WHAT: kept. WHY: resumed once approved
                                    say(&told, Told::Waiting { device });
                                    went.refused = Some(String::new()); // WHAT: nothing more to try. WHY: the waiting screen says why
                                    break;
                                }
                                Err(e) => {
                                    went.not_admitted(e); // WHAT: refused, or not reached. WHY: said, or tried again later
                                    continue;
                                }
                                Ok(_) => {} // WHAT: let in. WHY: carry on
                            }
                            // A kept token is checked before it is trusted,
                            // so a week-old one fails here rather than in the
                            // middle of saving somebody's takeoff.
                            match fresh.me() {
                                Ok(user) => {
                                    resumed = Some((fresh, user, address.clone())); // WHAT: let back in. WHY: the token still works
                                    break;
                                }
                                Err(e) => {
                                    if went.me_failed(&e) {
                                        break; // WHAT: the token was refused. WHY: it isn't sent anywhere else
                                    }
                                }
                            }
                        }
                        match resumed {
                            Some((fresh, user, address)) => {
                                if address != base {
                                    // Worth a line in the log: somebody
                                    // wondering why the office feels slow
                                    // should be able to find out that they
                                    // are coming in from outside.
                                    eprintln!(
                                        "the shop network did not answer; reached {address} instead"
                                    );
                                }
                                let session = Session {
                                    token,
                                    expires_in: 0,
                                    user,
                                    api_version: hub::API_VERSION,
                                };
                                client = Some(fresh);
                                say(&told, Told::SignedIn(Box::new(session)));
                            }
                            None => {
                                if let Some(said) = went.told() {
                                    say(&told, said); // WHAT: signed out (401 only), the reason, or "can't reach it, trying again". WHY: a kept sign-in is forgotten only when the server refuses it
                                }
                            }
                        }
                    }

                    Ask::SignOut => {
                        client = None;
                        say(&told, Told::SignedOut);
                    }

                    Ask::Remote => match connected(&client) {
                        // Asked whenever the Office panel opens. A server
                        // that cannot answer just now is not worth a message
                        // box -- the section simply does not appear.
                        Err(_) => {}
                        Ok(client) => match client.remote() {
                            Ok(remote) => say(&told, Told::RemoteIs(Box::new(remote))),
                            Err(_) => {}
                        },
                    },
                    Ask::RemoteOn { token, hostname } => match connected(&client) {
                        Err(e) => say(&told, Told::Trouble(e.to_string())),
                        Ok(client) => match client.remote_on(&token, &hostname) {
                            Ok(remote) => say(&told, Told::RemoteIs(Box::new(remote))),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },
                    Ask::RemoteOff => match connected(&client) {
                        Err(e) => say(&told, Told::Trouble(e.to_string())),
                        Ok(client) => match client.remote_off() {
                            Ok(remote) => say(&told, Told::RemoteIs(Box::new(remote))),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },
                    Ask::Projects => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.projects() {
                            Ok(list) => say(&told, Told::Projects(list)),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::People => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.people() {
                            Ok(list) => say(&told, Told::People(list)),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::AddPerson { name, email, password, role } => {
                        match connected(&client) {
                            Err(message) => say(&told, Told::Trouble(message)),
                            Ok(client) => {
                                match client.add_person(&name, &email, &password, role) {
                                    Ok(person) => people_now(
                                        client,
                                        &told,
                                        format!(
                                            "{} has an account here, as {}.",
                                            person.name,
                                            role_said(person.role)
                                        ),
                                    ),
                                    Err(e) => say(&told, Told::Trouble(e.to_string())),
                                }
                            }
                        }
                    }

                    Ask::ChangeRole { id, role } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.change_role(&id, role) {
                            Ok(person) => people_now(
                                client,
                                &told,
                                format!("{} is now {}.", person.name, role_said(person.role)),
                            ),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::RemovePerson { id, name } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.remove_person(&id) {
                            // The server takes their sessions and keys with
                            // them, and what they made stays. Worth saying,
                            // because the second half is the half somebody
                            // removing a colleague is anxious about.
                            Ok(_) => people_now(
                                client,
                                &told,
                                format!(
                                    "{name} has been removed. Their markups and sets stay.",
                                ),
                            ),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::Sets(project) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.sets(&project) {
                            Ok(list) => {
                                say(&told, Told::Sets(list));
                                folders_now(client, &told, &project); // WHAT: its folders and other files too. WHY: the Studio shows every folder, the empty ones and the files after the drawings.
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::Open { set, name } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => {
                            say(
                                &told,
                                Told::Progress {
                                    what: format!("Looking for {name}…"),
                                },
                            );
                            match fetch(client, &set, &name, &told) {
                                Ok((path, cached)) => {
                                    say(&told, Told::Downloaded { set, path, cached })
                                }
                                Err(message) => say(&told, Told::Trouble(message)),
                            }
                        }
                    },

                    Ask::Takeoff(set) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.takeoff(&set) {
                            Ok(t) => say(&told, Told::Takeoff(Box::new(t))),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::Sync {
                        set,
                        since,
                        sending,
                        scales,
                        quiet,
                    } => match connected(&client) {
                        // No server is not a problem. The markups are already
                        // in the file on disk; the sync catches up later.
                        Err(_) => {}
                        Ok(client) => {
                            let mut unsent = Vec::new(); // WHAT: scales to send again later. WHY: kept for the next sync
                            let mut refused = Vec::new(); // WHAT: scales the server turned down for good. WHY: said once, never retried
                            let mut down = false; // WHAT: whether the server couldn't take one for now. WHY: the rest wait too
                            for (page, measure) in scales {
                                if down {
                                    unsent.push((page, measure)); // WHAT: not tried while the server is down. WHY: tried next time
                                    continue;
                                }
                                match client.set_sheet_scale(&set, page, measure.as_deref()) {
                                    Ok(_) => {} // WHAT: kept by the office. WHY: done
                                    Err(e) if e.may_pass_later() => {
                                        down = true; // WHAT: the server can't for now. WHY: no point trying the others
                                        unsent.push((page, measure)); // WHAT: kept. WHY: tried again
                                    }
                                    Err(e) => refused.push(format!("sheet {}: {e}", page + 1)), // WHAT: refused for good. WHY: review M4: a 403 or a bad scale retried forever blocked the sync
                                }
                            }
                            if !unsent.is_empty() {
                                say(&told, Told::ScalesUnsent { set: set.clone(), scales: unsent }); // WHAT: back to the tab. WHY: tried again, never lost
                            }
                            if !refused.is_empty() {
                                say(&told, Told::Trouble(format!("The office server didn't keep the scale of {}. The markups still sync.", refused.join("; ")))); // WHAT: said plainly, once. WHY: the person knows the scale wasn't kept
                            }
                            let push: Vec<hub::NewMarkup> = sending
                                .iter()
                                .map(|(page, dictionary)| hub::NewMarkup {
                                    page: *page,
                                    dictionary: dictionary.clone(),
                                    replaces: None,
                                })
                                .collect();
                            // Sent first, so what comes back already includes
                            // them and this machine learns their names.
                            let sent: Vec<String> = if push.is_empty() {
                                Vec::new()
                            } else {
                                match client.push_markups(&set, &push) {
                                    Ok(page) => {
                                        page.markups.iter().map(|m| m.id.clone()).collect()
                                    }
                                    Err(e) => {
                                        say(&told, sync_failed(&set, quiet, e.to_string()));
                                        continue;
                                    }
                                }
                            };
                            let office_scales: Vec<(usize, Option<String>, u64)> = client
                                .sheets(&set)
                                .map(|sheets| sheets.into_iter().filter_map(|s| s.measure_at.map(|at| (s.page, s.measure, at))).collect())
                                .unwrap_or_default(); // WHAT: each sheet's office scale, or its clear, with when; none when they can't be read. WHY: a scale set or cleared on another seat reaches this one (review M5)
                            match client.markups(&set, since) {
                                Ok(page) => say(
                                    &told,
                                    Told::Synced {
                                        set,
                                        revision: page.revision,
                                        markups: page
                                            .markups
                                            .into_iter()
                                            .map(|m| (m.id, m.page, m.dictionary, m.removed))
                                            .collect(),
                                        sent,
                                        scales: office_scales, // WHAT: the office's scales. WHY: applied on this seat
                                    },
                                ),
                                Err(e) => {
                                    // The signal went between the push and the
                                    // read-back -- the trailer case. What was
                                    // sent is on the server whether or not we
                                    // got to read it, so record it before
                                    // saying anything went wrong.
                                    if !sent.is_empty() {
                                        say(
                                            &told,
                                            Told::Pushed {
                                                set: set.clone(),
                                                sent,
                                            },
                                        );
                                    }
                                    say(&told, sync_failed(&set, quiet, e.to_string()));
                                }
                            }
                        }
                    },

                    // Asked on sign-in and now and then after. A server that
                    // cannot answer just now is not worth a message box.
                    Ask::Chests => match connected(&client) {
                        Err(_) => {}
                        Ok(client) => match client.chests() {
                            Ok(list) => say(&told, Told::Chests(list)),
                            Err(e) => log::info!("could not list the office's tool chests: {e}"),
                        },
                    },

                    Ask::Plugins => match connected(&client) {
                        Err(_) => {}
                        Ok(client) => match client.plugins() {
                            Ok(list) => say(&told, Told::Plugins(list)),
                            Err(e) => log::info!("could not list the office's plugins: {e}"),
                        },
                    },

                    Ask::FetchPlugin { id, name } => match connected(&client) {
                        Err(_) => {}
                        Ok(client) => match client.plugin_file(&id) {
                            Ok(bytes) => {
                                let folder = crate::plugins::office_folder();
                                let path = folder.join(format!("{}.{}", safe(&id), crate::plugins::EXTENSION));
                                match std::fs::create_dir_all(&folder)
                                    .and_then(|_| std::fs::write(&path, &bytes))
                                {
                                    Ok(()) => say(&told, Told::PluginFetched { name }),
                                    Err(e) => log::warn!("could not keep plugin {id}: {e}"),
                                }
                            }
                            Err(e) => log::warn!("could not fetch plugin {id}: {e}"),
                        },
                    },

                    Ask::RunPlugin { id, input } => match connected(&client) {
                        Err(message) => say(&told, Told::PluginRan(Err(message))),
                        Ok(client) => {
                            // Its own thread: a plugin can think for a minute,
                            // and nothing else should wait behind it.
                            let client = client.clone();
                            let told = told.clone();
                            let repaint = repaint.clone();
                            std::thread::Builder::new()
                                .name(format!("plugin {id} on the server"))
                                .spawn(move || {
                                    let ran = match client.run_plugin(&id, &input) {
                                        Ok(plugin_api::Answer::Done(output)) => Ok(output),
                                        Ok(plugin_api::Answer::Failed(why)) => Err(why),
                                        Err(e) => Err(e.to_string()),
                                    };
                                    let _ = told.send(Told::PluginRan(ran));
                                    repaint.request_repaint();
                                })
                                .ok();
                        }
                    },

                    Ask::SharePlugin(path) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match std::fs::read(&path) {
                            Err(e) => say(&told, Told::Trouble(format!("{}: {e}", path.display()))),
                            Ok(bytes) => match client.upload_plugin(&bytes) {
                                Ok(shared) => {
                                    say(
                                        &told,
                                        Told::PluginShared(format!(
                                            "{} {} is shared with the office. Every seat picks it up within a few minutes.",
                                            shared.name, shared.version
                                        )),
                                    );
                                    if let Ok(list) = client.plugins() {
                                        say(&told, Told::Plugins(list));
                                    }
                                }
                                Err(e) => say(&told, Told::Trouble(e.to_string())),
                            },
                        },
                    },

                    Ask::RemovePlugin(id) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.remove_plugin(&id) {
                            Ok(_) => {
                                say(
                                    &told,
                                    Told::PluginShared(
                                        "Taken off the office's list. Each seat drops it the next time it looks.".into(),
                                    ),
                                );
                                if let Ok(list) = client.plugins() {
                                    say(&told, Told::Plugins(list));
                                }
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::FetchChest { id, name } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.chest_file(&id) {
                            Ok(bytes) => {
                                let folder = profiles_folder();
                                let extension = if chest::native::is_native(&bytes) {
                                    chest::native::EXTENSION
                                } else {
                                    "bpx"
                                };
                                let path = folder.join(format!("{}.{extension}", safe(&name)));
                                match std::fs::create_dir_all(&folder)
                                    .and_then(|_| std::fs::write(&path, &bytes))
                                {
                                    Ok(()) => say(&told, Told::ChestFetched { name, path }),
                                    Err(e) => say(
                                        &told,
                                        Told::Trouble(format!(
                                            "Could not keep that tool chest: {e}"
                                        )),
                                    ),
                                }
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::MakeSyncKey(name) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)), // WHAT: not signed in. WHY: said, as for every other key.
                        Ok(client) => match client.make_key(crate::serverui::SYNC_PURPOSE, &name) {
                            Ok(key) => {
                                say(&told, Told::IntegrationKey(Box::new(key))); // WHAT: the new key, to show once. WHY: the same place an integration key is shown.
                                office(client, &told); // WHAT: the key list again. WHY: the new key appears in it.
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())), // WHAT: the server's refusal. WHY: passed on as it is (only an administrator may make one).
                        },
                    },
                    Ask::MakeIntegrationKey(name) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.make_key("integration", &name) {
                            Ok(key) => {
                                say(&told, Told::IntegrationKey(Box::new(key)));
                                office(client, &told);
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::RevokeKey(id) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.revoke_key(&id) {
                            Ok(_) => office(client, &told),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::AddNotice(url) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.add_notice(&url) {
                            Ok(made) => {
                                say(&told, Told::NoticeMade(Box::new(made)));
                                office(client, &told);
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },
                    Ask::TestNotice(id) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => {
                            let said = match client.test_notice(&id) {
                                Ok(status) if status == "delivered" => "The test notice was delivered.".to_string(),
                                Ok(status) => format!("The test notice wasn't taken: {status}."),
                                Err(e) => e.to_string(),
                            };
                            say(&told, Told::NoticeTested(said));
                            office(client, &told);
                        }
                    },
                    Ask::RemoveNotice(id) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.remove_notice(&id) {
                            Ok(_) => office(client, &told),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::ConnectAssistant { .. } if hub::sealed::is_sealed() => {
                        say(&told, Told::Trouble(hub::sealed::refusal("The assistant")));
                    }
                    Ask::ConnectAssistant { computer } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => {
                            let name = format!("Assistant on {computer}");
                            let made = client
                                .make_key("assistant", &name)
                                .map_err(|e| e.to_string())
                                .and_then(|k| k.key.ok_or_else(|| "the server made no key".to_string()));
                            let server_name = client
                                .health()
                                .map(|h| h.name)
                                .unwrap_or_default();
                            let result = made.and_then(|key| {
                                crate::assistant::keep(&crate::assistant::Connection {
                                    base: client.base().to_string(),
                                    key,
                                    name: server_name.clone(),
                                    pin: client.pin().map(str::to_string), // WHAT: the server's pin, when on its HTTPS. WHY: the assistant checks the same certificate
                                })?;
                                crate::assistant::add_to_assistant_app()
                            });
                            match result {
                                Ok(places) => say(
                                    &told,
                                    // WHAT: what the person is told once the assistant app is connected. WHY: names the Help command that checks it, as the menu shows it.
                                    Told::AssistantConnected(format!(
                                        "The assistant app can read {}'s takeoffs now, and work \
                                         alongside you in this window — it proposes, only you \
                                         draw. Quit the assistant app from the tray (right-click its \
                                         icon, Quit — closing the window is not enough) and open \
                                         it again, then ask it something like \"what's on this \
                                         sheet?\" ({} settings file{} updated. Help → Test Assistant \
                                         Connection checks it any time.)",
                                        if server_name.is_empty() { "the office" } else { &server_name },
                                        places.len(),
                                        if places.len() == 1 { "" } else { "s" }
                                    )),
                                ),
                                Err(why) => say(&told, Told::Trouble(format!("The assistant could not be connected: {why}"))),
                            }
                        }
                    },

                    Ask::NoticeInstalled => {
                        let told = told.clone();
                        let repaint = repaint.clone();
                        std::thread::Builder::new()
                            .name("hyperview-installed".into())
                            .spawn(move || {
                                if let Some(version) = crate::install::waiting_version() {
                                    let _ = told.send(Told::UpdateReady(version));
                                    repaint.request_repaint();
                                }
                            })
                            .ok();
                    }

                    Ask::CheckForUpdate { asked, .. } if !crate::edition::updates_itself() => {
                        if asked {
                            say(
                                &told,
                                Told::Trouble("This copy is kept up to date by the App Store.".into()),
                            );
                        }
                    }
                    Ask::CheckForUpdate {
                        running,
                        channel,
                        asked,
                    } if hub::sealed::is_sealed() => {
                        // A sealed office is updated by its administrator from
                        // a signed file, not by this program reaching out. Say
                        // so only when somebody asked; the check that runs by
                        // itself at start-up stays quiet.
                        if asked {
                            say(&told, Told::Trouble(hub::sealed::refusal("Checking for updates")));
                        }
                        let _ = (running, channel);
                    }
                    Ask::CheckForUpdate {
                        running,
                        channel,
                        asked,
                    } => {
                        // Its own thread: fetching a new version takes a
                        // minute on a slow line, and drawings must not wait
                        // behind it.
                        let client = client.clone();
                        let told = told.clone();
                        let repaint = repaint.clone();
                        std::thread::Builder::new()
                            .name("hyperview-update".into())
                            .spawn(move || {
                                let tell = |message: Told| {
                                    let _ = told.send(message);
                                    repaint.request_repaint();
                                };
                                check_for_update(client.as_ref(), &running, channel, asked, &tell)
                            })
                            .ok();
                    }

                    Ask::NewProject { number, name } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.create_project(&number, &name) {
                            Ok(_) => match client.projects() {
                                Ok(list) => say(&told, Told::Projects(list)),
                                Err(e) => say(&told, Told::Trouble(e.to_string())),
                            },
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::UploadSets { project, files } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => {
                            let mut failed = Vec::new();
                            for path in &files {
                                let filename = path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| "drawing.pdf".into());
                                let name = path
                                    .file_stem()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| filename.clone());
                                let bytes = match std::fs::read(path) {
                                    Ok(bytes) => bytes,
                                    Err(e) => {
                                        failed.push(format!("{filename}: {e}"));
                                        continue;
                                    }
                                };
                                say(
                                    &told,
                                    Told::Progress {
                                        what: format!(
                                            "Putting {filename} on the server ({:.0} MB)…",
                                            bytes.len() as f64 / 1_048_576.0
                                        ),
                                    },
                                );
                                if let Err(e) = client.upload_set(&project, &name, &filename, &bytes) {
                                    failed.push(format!("{filename}: {e}"));
                                }
                            }
                            match client.sets(&project) {
                                Ok(list) => say(&told, Told::Sets(list)),
                                Err(e) => say(&told, Told::Trouble(e.to_string())),
                            }
                            if let Ok(list) = client.projects() {
                                say(&told, Told::Projects(list));
                            }
                            if !failed.is_empty() {
                                say(
                                    &told,
                                    Told::Trouble(format!(
                                        "Not put on the server:\n{}",
                                        failed.join("\n")
                                    )),
                                );
                            }
                        }
                    },

                    Ask::ShareChest(path) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => {
                            let filename = path
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| "chest.bpx".into());
                            let name = path
                                .file_stem()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| filename.clone());
                            // The office gets Excalibur View's own file, whatever it
                            // was picked as: a Revu file is converted on the way.
                            let read = std::fs::read(&path).map(|bytes| {
                                if chest::native::is_native(&bytes) {
                                    (filename.clone(), bytes)
                                } else {
                                    match chest::Profile::read(&bytes) {
                                        Some(profile) => (
                                            format!("{name}.{}", chest::native::EXTENSION),
                                            chest::native::write(&profile, &format!("Revu: {filename}")),
                                        ),
                                        None => (filename.clone(), bytes),
                                    }
                                }
                            });
                            match read {
                                Err(e) => say(&told, Told::Trouble(format!("{filename}: {e}"))),
                                Ok((filename, bytes)) => match client.upload_chest(&name, &filename, &bytes) {
                                    Ok(_) => match client.chests() {
                                        Ok(list) => say(&told, Told::Chests(list)),
                                        Err(e) => say(&told, Told::Trouble(e.to_string())),
                                    },
                                    Err(e) => say(&told, Told::Trouble(e.to_string())),
                                },
                            }
                        }
                    },

                    Ask::Standing => {
                        let Some((base, _)) = waiting.as_ref() else { continue }; // WHAT: nothing waits. WHY: a late tick
                        if let Ok(me) = open(base).and_then(|c| c.device_me()) {
                            let approved = me.state == "approved"; // WHAT: let in. WHY: then what waited is done
                            let over = approved || me.state == "refused" || me.state == "removed"; // WHAT: answered, one way or the other. WHY: nothing more to wait for
                            say(&told, Told::Standing(me));
                            if over {
                                if let Some((_, ask)) = waiting.take() {
                                    if approved {
                                        let _ = again.send(ask); // WHAT: what waited, asked again. WHY: the person carries on without pressing anything
                                    }
                                }
                            }
                        } // WHAT: no answer this time is asked again in 5 s. WHY: a server busy for a moment never ends the wait
                    }
                    Ask::StopWaiting => waiting = None, // WHAT: forgotten. WHY: the person closed the screen
                    Ask::Confirmed { base, what } => {
                        if let Ok(mut said) = confirmations().lock() {
                            said.insert(base, what); // WHAT: the pin confirmed for that address, this run. WHY: the next connection to it goes on, if it shows that very pin
                        }
                    }
                    Ask::Computers => {
                        if let Ok(client) = connected(&client) {
                            computers_now(client, &told, None); // WHAT: the list, quietly. WHY: a computer that isn't an admin's simply has no such section
                        }
                    }
                    Ask::Computer { id, change, name } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => {
                            let done = match change {
                                ComputerChange::Approve => client.approve_device(&id, false).map(|_| format!("{name} can use the office server now.")),
                                ComputerChange::ApproveAsAdmin => client.approve_device(&id, true).map(|_| format!("{name} can use the office server now, and approve other computers.")),
                                ComputerChange::Refuse => client.refuse_device(&id).map(|_| format!("{name} was refused.")),
                                ComputerChange::Remove => client.remove_device(&id).map(|_| format!("{name} was removed. It has to ask again to come back.")),
                                ComputerChange::MakeAdmin => client.device_admin(&id, true).map(|_| format!("{name} can approve other computers now.")),
                                ComputerChange::UnmakeAdmin => client.device_admin(&id, false).map(|_| format!("{name} can't approve other computers any more.")),
                            }; // WHAT: the change, and a plain sentence. WHY: said where the button was
                            match done {
                                Ok(note) => computers_now(client, &told, Some(note)),
                                Err(e) => computers_now(client, &told, Some(e.to_string())), // WHAT: why not, under the list. WHY: "make someone else an admin first" is a sentence to read
                            }
                        }
                    },
                    Ask::Office => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => office(client, &told),
                    },

                    // Asked quietly: a server that cannot say is simply not
                    // shown as licensed or not, never an error in anybody's face.
                    Ask::License => {
                        if let Ok(client) = connected(&client) {
                            if let Ok(standing) = client.license() {
                                say(&told, Told::License { standing: standing.map(Box::new), added: false });
                            }
                            if let Ok(Some(office)) = client.office_parts() {
                                say(&told, Told::Parts(office.parts)); // WHAT: the parts and how each is. WHY: shown under the license
                            }
                        }
                    }

                    // Asked quietly: a server older than sign-offs, or a set with none, shows no button.
                    Ask::SignOffs(set) => {
                        if let Ok(client) = connected(&client) {
                            if let Ok(lines) = client.signoffs(&set) {
                                say(&told, Told::SignOffs { set, lines }); // WHAT: the lines. WHY: the button and the list.
                            }
                        }
                    }
                    Ask::TabletJobs => match connected(&client) {
                        Err(message) => say(&told, Told::TabletTrouble(message)), // WHAT: not signed in. WHY: said
                        Ok(client) => match client.tablet_jobs() {
                            Ok(jobs) => say(&told, Told::TabletJobs(jobs)), // WHAT: the list. WHY: drawn
                            Err(e) if e.code() == Some("not_found") => say(&told, Told::TabletUnsupported), // WHAT: an office server before 0.8.0. WHY: the desktop layout stays
                            Err(e) => say(&told, Told::TabletTrouble(crate::tablet::trouble_words(&e))), // WHAT: no connection or a refusal. WHY: said plainly
                        },
                    },
                    Ask::Tablet(project) => match connected(&client) {
                        Err(message) => say(&told, Told::TabletTrouble(message)), // WHAT: not signed in. WHY: said
                        Ok(client) => match client.tablet(&project) {
                            Ok(view) => say(&told, Told::TabletJob(Box::new(view))), // WHAT: the job. WHY: drawn
                            Err(e) => say(&told, Told::TabletTrouble(crate::tablet::trouble_words(&e))), // WHAT: why not. WHY: said plainly
                        },
                    },
                    Ask::TabletSign { project, id, name, strokes } => match connected(&client) {
                        Err(message) => say(&told, Told::TabletSignFailed(message)), // WHAT: not signed in. WHY: the pad stays open
                        Ok(client) => match client.sign_off(&id, &name, &strokes) {
                            Ok(_) => match client.tablet(&project) {
                                Ok(view) => say(&told, Told::TabletSigned(Box::new(view))), // WHAT: signed, and the job as it is now. WHY: the Delivered screen
                                Err(e) => say(&told, Told::TabletSignFailed(format!("Signed, but the ticket couldn't be read again: {}", crate::tablet::trouble_words(&e)))), // WHAT: signed, not refreshed. WHY: said truthfully
                            },
                            Err(e) => say(&told, Told::TabletSignFailed(crate::tablet::trouble_words(&e))), // WHAT: not signed. WHY: no connection, or already signed, in plain words
                        },
                    },
                    Ask::Sign { set, id, name, strokes } => match connected(&client) {
                        Err(message) => say(&told, Told::SignFailed(message)), // WHAT: not connected. WHY: said; the pad stays open.
                        Ok(client) => match client.sign_off(&id, &name, &strokes) {
                            Ok(_) => match client.signoffs(&set) {
                                Ok(lines) => say(&told, Told::SignOffs { set, lines }), // WHAT: the lines, this one signed. WHY: the list updates and the pad closes.
                                Err(e) => say(&told, Told::SignFailed(format!("Signed, but the list couldn't be read again: {e}"))), // WHAT: signed, not refreshed. WHY: said truthfully.
                            },
                            Err(e) => say(&told, Told::SignFailed(format!("Not signed: {e}"))), // WHAT: refused (already signed, or off the pad). WHY: the server's own words.
                        },
                    },
                    Ask::CopySet { set, name } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.copy_set(&set, "") {
                            Ok(copy) => {
                                say(&told, Told::Copied { name: name.clone(), copy: Box::new(copy) });
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },
                    Ask::AddLicense(path) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match std::fs::read_to_string(&path) {
                            Err(e) => say(&told, Told::Trouble(format!("{}: {e}", path.display()))),
                            Ok(text) => match client.add_license(&text) {
                                Ok(standing) => say(
                                    &told,
                                    Told::License { standing: Some(Box::new(standing)), added: true },
                                ),
                                Err(e) => say(&told, Told::Trouble(e.to_string())),
                            },
                        },
                    },
                    Ask::AddLicenseText(text) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.add_license(text.trim()) {
                            Ok(standing) => say(
                                &told,
                                Told::License { standing: Some(Box::new(standing)), added: true },
                            ),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    // Fleet watches a server from outside the company.
                    Ask::WatchWithFleet { .. } | Ask::StopFleet if hub::sealed::is_sealed() => {
                        say(&told, Told::Trouble(hub::sealed::refusal("Excalibur Fleet")));
                    }
                    Ask::WatchWithFleet { name, base } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.change_fleet_access(true) {
                            Ok(access) => {
                                let key = access.key.unwrap_or_default();
                                match crate::fleetlink::register(&name, &base, &key) {
                                    Ok(status) => say(
                                        &told,
                                        Told::FleetWatching {
                                            note: format!(
                                                "Excalibur Fleet is watching this server, as \
                                                 \"{}\" ({status} on the board).",
                                                crate::fleetlink::board_name(&name)
                                            ),
                                            key: None,
                                        },
                                    ),
                                    Err(why) => say(
                                        &told,
                                        Told::FleetWatching {
                                            note: format!(
                                                "{why} Give whoever looks after this company's \
                                                 computers this address and key. The key is \
                                                 shown once."
                                            ),
                                            key: Some(key),
                                        },
                                    ),
                                }
                                office(client, &told);
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::StopFleet => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.change_fleet_access(false) {
                            Ok(_) => office(client, &told),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::JoinCodeDays(days) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => {
                            match client.change_joining_fully(None, None, false, Some(days)) {
                                Ok(_) => office(client, &told),
                                Err(e) => say(&told, Told::Trouble(e.to_string())),
                            }
                        }
                    },
                    Ask::MakeInvite { email, name, role } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.invite(&email, &name, &role, None) {
                            Ok(made) => {
                                say(&told, Told::InviteMade(Box::new(made))); // WHAT: its code, to show. WHY: handed over by the administrator
                                office(client, &told); // WHAT: the list read again. WHY: it shows the new one
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())), // WHAT: why not, in the server's words. WHY: a bad address or too many waiting
                        },
                    },
                    Ask::DropInvite(code) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.drop_invite(&code) {
                            Ok(_) => office(client, &told), // WHAT: the list read again. WHY: it is gone from it
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },
                    Ask::NewJoinCode => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.change_joining(Some("code"), None, true) {
                            Ok(_) => office(client, &told),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::UpdateChannel(channel) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.change_update_channel(&channel) {
                            Ok(_) => office(client, &told),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::ChangePassword { current, new } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)),
                        Ok(client) => match client.change_password(&current, &new) {
                            Ok(_) => say(&told, Told::PasswordChanged),
                            Err(e) => say(&told, Told::Trouble(e.to_string())),
                        },
                    },

                    Ask::OpenFile { name, .. } if crate::openwith::runs_itself(&name) => say(&told, Told::Trouble(crate::openwith::RUNS_ITSELF.to_string())), // WHAT: a program or a shortcut, refused before it is fetched. WHY: it never reaches this computer.
                    Ask::OpenFile { file, name } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)), // WHAT: not signed in. WHY: said.
                        Ok(client) => match client.file_bytes(&file) {
                            Ok(bytes) => match crate::openwith::save_copy(&file, &name, &bytes) {
                                Ok(path) => say(&told, Told::FileReady { path, name }), // WHAT: the copy, ready to hand to its program. WHY: the window opens it, or offers it on a tablet.
                                Err(message) => say(&told, Told::Trouble(message)), // WHAT: it couldn't be saved. WHY: said.
                            },
                            Err(e) => say(&told, Told::Trouble(e.to_string())), // WHAT: refused or unreachable. WHY: said.
                        },
                    },

                    Ask::SetFolderRule { project, folder, see } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)), // WHAT: not signed in. WHY: said.
                        Ok(client) => match client.set_folder_rule(&project, &folder, &see) {
                            Ok(answer) => {
                                let notes: Vec<String> = answer["notes"].as_array().map(|n| n.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(); // WHAT: what the server wants said. WHY: a rule wider than its parent, a group made empty.
                                let said = if notes.is_empty() { format!("{folder}: {}.", see.words()) } else { notes.join(" ") }; // WHAT: the sentence for the status line. WHY: the person sees what happened.
                                folders_now(client, &told, &project); // WHAT: the folders read again. WHY: the Studio shows the new rule.
                                say(&told, Told::Said(said)); // WHAT: the sentence. WHY: shown.
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())), // WHAT: refused. WHY: said.
                        },
                    },

                    Ask::Groups => match connected(&client) {
                        Err(_) => {} // WHAT: not signed in. WHY: the section just doesn't show.
                        Ok(client) => {
                            if let Ok(groups) = client.groups() {
                                say(&told, Told::Groups(groups)); // WHAT: the groups. WHY: Studio, Office, People.
                            } // WHAT: an older server has none. WHY: the section stays empty rather than showing an error.
                        }
                    },

                    Ask::MakeGroup(name) => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)), // WHAT: not signed in. WHY: said.
                        Ok(client) => match client.make_group(&name).and_then(|_| client.groups()) {
                            Ok(groups) => {
                                say(&told, Told::Groups(groups)); // WHAT: the groups now. WHY: the new one shows.
                                say(&told, Told::Said(format!("Made the group {name}. Tick the people in it."))); // WHAT: what to do next. WHY: an empty group gives nobody anything.
                            }
                            Err(e) => say(&told, Told::Trouble(e.to_string())), // WHAT: refused. WHY: said.
                        },
                    },

                    Ask::ChangeGroup { group, person, on } => match connected(&client) {
                        Err(message) => say(&told, Told::Trouble(message)), // WHAT: not signed in. WHY: said.
                        Ok(client) => match client.change_group(&group, &person, on).and_then(|_| client.groups()) {
                            Ok(groups) => say(&told, Told::Groups(groups)), // WHAT: the groups now. WHY: the tick shows.
                            Err(e) => say(&told, Told::Trouble(e.to_string())), // WHAT: refused. WHY: said.
                        },
                    },
                }
                if let Some(signed_in) = client.as_ref() {
                    let fresh_sign_in = kept_for.as_deref() != signed_in.token(); // WHAT: whether this is a sign-in not yet checked for. WHY: somebody else signing in on this seat must not open the last person's copies.
                    if fresh_sign_in || last_kept_look.is_none_or(|at: std::time::Instant| at.elapsed() >= KEPT_LOOK_EVERY) {
                        last_kept_look = Some(std::time::Instant::now()); // WHAT: looked now. WHY: not again for a while.
                        kept_for = signed_in.token().map(str::to_string); // WHAT: the sign-in checked for. WHY: as above.
                        let gone = look_at_kept(signed_in); // WHAT: kept copies this person may no longer see, taken off. WHY: an administrator's change reaches this computer too.
                        if gone > 0 {
                            say(&told, Told::Said(format!("Took {gone} drawing(s) off this computer that you can no longer see on the server."))); // WHAT: said. WHY: nobody wonders where a drawing went.
                        }
                    }
                }
            }
        })
        .expect("a thread for the server");

    Link {
        to: to_worker,
        from: from_worker,
    }
}

fn sync_failed(set: &str, quiet: bool, why: String) -> Told {
    if quiet {
        log::info!("markups for {set} did not sync: {why}");
        Told::SyncFailed(set.to_string())
    } else {
        Told::Trouble(why)
    }
}

/// How long a seat leaves between asking whether there is a newer version.
///
/// Signed in to its company's server, a quarter of an hour: the question goes
/// no further than the office, and the server looks at the publisher's feed
/// for everybody. On its own, an hour, because then it is GitHub being asked,
/// which answers sixty questions an hour from any one office's address. When
/// the server said it was still fetching one, two minutes.
pub fn update_interval(signed_in: bool, server_looking: bool) -> std::time::Duration {
    let minutes = match (signed_in, server_looking) {
        (true, true) => 2,
        (true, false) => 15,
        (false, _) => 60,
    };
    std::time::Duration::from_secs(minutes * 60)
}

/// Where an offered update came from.
enum Source {
    Server, // WHAT: the office server. WHY: downloaded from it, and its hold honoured
    Feed(Box<(hub::feed::Feed, hub::feed::Found)>), // WHAT: the publisher's feed, boxed. WHY: downloaded from the release itself; boxed so the enum stays small (clippy large_enum_variant)
}

/// Whether the office server's refusal means it turned this computer away
/// (its device list, or a sign-in it no longer takes), rather than that it
/// couldn't answer.
fn turned_away(error: &str) -> bool {
    matches!(error, "device_unknown" | "unauthorised" | "clock_behind") // WHAT: the gate's and the sign-in's words. WHY: 0.7.2: then the publisher's feed is asked instead, so a computer its server shuts out can always update
}

/// The newest build on the publisher's feed for this platform and channel,
/// when it is newer than `running`; otherwise the words to say.
fn newest_on_the_feed(running: &str, channel: Channel) -> Result<(UpdateOffer, Source), String> {
    let url = crate::trust::HOME_FEED.trim(); // WHAT: the publisher's releases page. WHY: built in, never taken from a server
    if url.is_empty() {
        return Err("This copy was built without an update page to read.".into()); // WHAT: said. WHY: nothing to ask
    }
    let feed = hub::feed::Feed::new(url); // WHAT: the feed's reader. WHY: kept with the offer, to download from
    match feed.newest(channel) { // WHAT: the newest release on this seat's channel. WHY: a stable seat sees only full releases marked stable
        // Its own platform's build, not whichever one the manifest happens to
        // name first. A release with nothing for this Mac is "nothing new",
        // the same as no release at all.
        Ok(Some(found)) if found.published.app_for(platform()).is_some_and(|r| hub::update::newer(&r.version, running)) => {
            let release = found.published.app_for(platform()).cloned(); // WHAT: this platform's build. WHY: offered
            Ok((UpdateOffer { release, pinned_to: None, required: false, looking: false }, Source::Feed(Box::new((feed, found)))))
        }
        Ok(_) => Err(format!("Excalibur View {running} is the newest version.")), // WHAT: nothing newer. WHY: said when asked
        // Quietly unless somebody asked. A seat that cannot reach the
        // internet is an ordinary Tuesday on a shop floor.
        Err(e) => Err(format!("The update page could not be reached: {e}")), // WHAT: why not. WHY: said when asked
    }
}

/// Asks whether there is a newer Hyperview and, when this copy looks after
/// itself, fetches it, checks it against the signing key compiled into this
/// program, and puts it in place for the next start.
///
/// A seat signed in to its company's server asks that server, always: the
/// administrator may be holding the office on one version. A seat with no
/// server asks the publisher's feed itself.
///
/// `asked` is somebody pressing "Check for Updates". They are told the answer
/// whatever it is; otherwise only a newer version is worth saying anything
/// about.
fn check_for_update(
    client: Option<&Client>,
    running: &str,
    channel: Channel,
    asked: bool,
    told: &dyn Fn(Told),
) {
    // One at a time. Two checks racing would download the same file twice
    // and put it in place twice.
    static CHECKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = CHECKING.lock();

    let say = told;
    let note = |words: String| {
        log::info!("update check: {words}");
        if asked {
            say(Told::UpdateNote(words));
        }
    };
    // Something newer may be in place already: an update fetched earlier, or
    // a newer download somebody double-clicked while this window was open.
    let waiting = crate::install::waiting_version();
    if let Some(version) = waiting.clone() {
        say(Told::UpdateReady(version));
    }
    let asked_server = client.map(|client| if asked { client.update_offer_now(running, channel, platform()) } else { client.update_offer(running, channel, platform()) }); // WHAT: the office server's answer, when there is a server. WHY: it may be holding the office on one version
    let (offer, from) = match asked_server {
        Some(Ok(offer)) => (offer, Source::Server), // WHAT: the server's offer. WHY: as always
        Some(Err(hub::client::Trouble::Refused(p))) if turned_away(&p.error) => {
            log::info!("update check: the office server turned this computer away ({}); asking the publisher's feed", p.error); // WHAT: noted. WHY: 0.7.2: a computer its server no longer lets in still finds the version that can ask to be let in
            match newest_on_the_feed(running, channel) {
                Ok(found) => found, // WHAT: the feed's newer build. WHY: checked against the keys built into this program like any other
                Err(words) => return note(words), // WHAT: nothing newer, or no feed. WHY: said when asked
            }
        }
        Some(Err(e)) => return note(format!("Your server could not be asked about updates: {e}")), // WHAT: not reached, or another trouble. WHY: as always; tried again at the next check
        None => match newest_on_the_feed(running, channel) {
            Ok(found) => found, // WHAT: the feed's newer build. WHY: a seat with no server looks after itself
            Err(words) => return note(words), // WHAT: nothing newer, or no feed. WHY: said when asked
        },
    };
    let release = offer.release.clone();
    let looking = offer.looking;
    let pinned = offer.pinned_to.clone();
    say(Told::Update(Box::new(offer)));
    let Some(release) = release else {
        if let Some(version) = waiting {
            return note(format!(
                "Excalibur View {version} is installed and takes over when Excalibur View restarts."
            ));
        }
        return note(match pinned {
            Some(version) if version != running => format!(
                "Your administrator is holding the office on version {version}."
            ),
            Some(_) => format!(
                "Your administrator is holding the office on {running}, which is this one."
            ),
            None if looking => "Your server is fetching a new version. It is offered here \
                                the moment it has it."
                .into(),
            None => format!("Excalibur View {running} is the newest version."),
        });
    };
    log::info!("update check: version {} is on offer", release.version);
    // WHAT: an offer no newer than this one taken only when the administrator's hold names exactly it, over a channel
    // nobody between can change. WHY: otherwise anyone able to answer for the server (a man in the middle on plain HTTP)
    // could put back an older signed build with known faults (audit, 2026-11-11). A hold over pinned or checked HTTPS
    // still moves the office back on purpose.
    if !hub::update::newer(&release.version, running) {
        let trusted = client.is_some_and(|c| c.pin().is_some() || c.base().starts_with("https://")); // WHAT: pinned HTTPS, or HTTPS its certificate authority vouches for. WHY: the offer can't have been changed on the way
        let held_there = pinned.as_deref() == Some(release.version.as_str()) && release.version != running; // WHAT: the administrator's hold names this very version, not the one running. WHY: the only reason to go back; the running build is never put in again on every check (audit re-check)
        if !(matches!(from, Source::Server) && trusted && held_there) {
            log::warn!("update check: version {} is not newer than {running}; not taken", release.version);
            return note(format!("Excalibur View {running} is not replaced by the older {} it was offered.", release.version));
        }
    }
    if !crate::install::updates_itself() {
        return;
    }
    if crate::install::already_waiting(&release) {
        return say(Told::UpdateReady(release.version));
    }
    // Never back over something newer already in place.
    if let Some(version) = waiting.filter(|v| !hub::update::newer(&release.version, v)) {
        return say(Told::UpdateReady(version));
    }
    let bytes = match &from {
        Source::Server => client.map_or_else(|| Err("no server".into()), |c| c.download_update(&release.download).map_err(|e| e.to_string())), // WHAT: from the office server, or why not. WHY: clippy map_unwrap_or
        Source::Feed(boxed) => match boxed.1.url(&release.download) {
            Some(url) => boxed.0.fetch(url), // WHAT: from the publisher's feed. WHY: the release's own file
            None => Err(format!("the release has no file called {}", release.download)),
        },
    };
    match bytes.and_then(|bytes| crate::install::put_in_place(&release, &bytes)) {
        Ok(()) => {
            log::info!("update check: version {} is in place", release.version);
            say(Told::UpdateReady(release.version))
        }
        Err(why) => {
            log::warn!("update not installed: {why}");
            say(Told::UpdateRefused(why));
        }
    }
}

fn office(client: &Client, told: &Sender<Told>) {
    let fleet = client.fleet_access().unwrap_or_default();
    let keys = client.keys().unwrap_or_default();
    // A server from before change notices simply has none.
    let notices = client.notices().unwrap_or_default();
    let invites = client.invites().unwrap_or_default(); // WHAT: the invitations not used yet; none from a server that can't say. WHY: listed in the Office panel
    match (client.joining(), client.update_settings()) {
        (Ok(joining), Ok(updates)) => {
            let _ = told.send(Told::Office(Box::new(Office {
                joining,
                updates,
                fleet,
                keys,
                notices,
                invites,
            })));
        }
        (Err(e), _) | (_, Err(e)) => {
            let _ = told.send(Told::Trouble(e.to_string()));
        }
    }
}

/// Sends what just happened together with the list as it now stands.
///
/// Asking the server again rather than editing the list here is deliberate:
/// the server is what decides, and a screen that guesses at the answer is a
/// screen that will eventually be wrong about who can do what.
fn people_now(client: &Client, told: &Sender<Told>, said: String) {
    let _ = match client.people() {
        Ok(people) => told.send(Told::PeopleChanged { people, said }),
        // The change worked; only the re-read did not. Say so, rather than
        // reporting a failure that did not happen.
        Err(e) => told.send(Told::Trouble(format!("{said} The list did not come back: {e}"))),
    };
}

/// A role as somebody would say it out loud.
fn role_said(role: hub::Role) -> &'static str {
    match role {
        hub::Role::Viewer => "a viewer",
        hub::Role::Estimator => "an estimator",
        hub::Role::Admin => "an administrator",
    }
}

/// How often a signed-in seat asks about the drawings it keeps.
const KEPT_LOOK_EVERY: Duration = Duration::from_secs(5 * 60); // WHAT: five minutes. WHY: soon enough that a folder taken away goes from a tablet the same morning, rarely enough to cost nothing.

/// Asks the server about every drawing this seat keeps, and takes off the
/// ones its person may no longer see. How many went.
fn look_at_kept(client: &Client) -> usize {
    let folder = cache_folder(); // WHAT: where the copies are. WHY: checked.
    let gone = crate::kept::forget_unseen(&folder, true, |set| match client.set(set) {
        Ok(_) => crate::kept::Seen::Yes, // WHAT: still theirs. WHY: the server answered it.
        Err(hub::client::Trouble::Refused(problem)) if problem.error == "not_found" => crate::kept::Seen::No, // WHAT: not found for this person. WHY: taken away, or never theirs.
        Err(_) => crate::kept::Seen::CantTell, // WHAT: anything else. WHY: never taken off on a guess.
    }); // WHAT: asked, and the copies taken off. WHY: an administrator's change reaches this computer too.
    for path in &gone {
        log::info!("took {} off this computer: its person can no longer see it", path.display()); // WHAT: written in the log. WHY: so a missing file can be explained.
    }
    for path in crate::openwith::forget_old_copies(crate::openwith::COPY_KEPT_FOR) {
        log::info!("took {} off this computer: a copy opened over an hour ago", path.display()); // WHAT: an old copy gone, and written down. WHY: a copy of a file in a folder later taken away doesn't stay.
    }
    gone.len()
}

/// A project's folders and files read again, and told. An older server that
/// has neither is told as none, without a message.
fn folders_now(client: &Client, told: &Sender<Told>, project: &str) {
    let folders = client.folders(project).unwrap_or_default(); // WHAT: its folders. WHY: an older server has no such route, which is no folders.
    let files = client.files(project).unwrap_or_default(); // WHAT: its files. WHY: likewise.
    let _ = told.send(Told::Folders { project: project.to_string(), folders, files }); // WHAT: told. WHY: the Studio shows them.
}

fn connected(client: &Option<Client>) -> Result<&Client, String> {
    client
        .as_ref()
        .ok_or_else(|| "Not signed in to a server.".to_string())
}

/// Downloads a drawing into the cache, or finds it already there.
fn fetch(
    client: &Client,
    set: &str,
    name: &str,
    told: &Sender<Told>,
) -> Result<(PathBuf, bool), String> {
    let details = client.set(set).map_err(|e| e.to_string())?;
    // Asked for by id alone (a link, the assistant), it goes by the set's own name:
    // that is what the tab, the window's title and the assistant call it.
    let name = if name.trim().is_empty() || name == set { details.name.as_str() } else { name };
    let stem = name
        .strip_suffix(".pdf")
        .or_else(|| name.strip_suffix(".PDF"))
        .unwrap_or(name);
    let folder = cache_folder();
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    // Named by digest and by what it is called, so the cache is both
    // collision-free and something a person can look through.
    let path = folder.join(format!("{}-{}.pdf", &details.digest[..12], safe(stem)));

    if path.exists() {
        // Trust it only if it really is those bytes. A half-written cache file
        // opening as a drawing set is a worse morning than downloading again.
        if let Ok(bytes) = std::fs::read(&path) {
            use sha2::{Digest, Sha256};
            let have: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if have == details.digest {
                crate::kept::remember(&folder, set, &path); // WHAT: written down against its set. WHY: taken off again if its person stops being allowed it.
                return Ok((path, true));
            }
        }
    }

    let _ = told.send(Told::Progress {
        what: format!("Downloading {name} ({:.0} MB)…", details.bytes as f64 / 1_048_576.0),
    });
    let bytes = client
        .download(set, None)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "The server sent nothing.".to_string())?;

    let temp = path.with_extension("part");
    std::fs::write(&temp, &bytes).map_err(|e| format!("{}: {e}", temp.display()))?;
    std::fs::rename(&temp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    crate::kept::remember(&folder, set, &path); // WHAT: written down against its set. WHY: as above.
    Ok((path, false))
}

/// What this build is, for asking the server about updates.
///
/// The same string the feed publishes under and the same string that goes
/// into the signature, because a seat asking for one name and a release
/// carrying another is a seat that never updates and never says why.
pub fn platform() -> &'static str {
    hub::feed::APP_PLATFORM
}

/// Makes a name safe to be part of a filename.
pub(crate) fn safe(name: &str) -> String {
    let kept = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '-'
            }
        })
        .take(60)
        .collect::<String>()
        .trim()
        .to_string(); // WHAT: letters, digits, dashes, underscores and spaces, sixty at most. WHY: nothing a path reads as a folder, a drive or a stream.
    crate::openwith::not_a_device(kept) // WHAT: a Windows device's name (`NUL`, `CON`, `COM1`) given `_` in front. WHY: a tool chest or plugin the server names `NUL` was otherwise written to a device, not a file.
}

/// What the window remembers about a server between sessions.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Remembered {
    pub base: String,
    /// A session token. Not a password — Hyperview never keeps one of those.
    pub token: String,
    pub name: String,
    pub user: String,
    /// Where the same server answers from outside the shop, when it told us.
    ///
    /// This is the whole of the jobsite feature as a seat sees it: somebody
    /// who used Excalibur View in the office opens it in a truck and it
    /// works. They never type an address, because the server mentioned this
    /// one while they were on its own network.
    #[serde(default)]
    pub reachable_at: Option<String>,
}

/// A server's name as a seat remembered it, without what older seats wrote
/// after it.
///
/// Before 0.6.6 the connect window saved "Example steel Shop Server · version 0.6.3"
/// as the server's name, so the version a seat first met a server on stayed on
/// screen for good, however many times the server updated since. The name is
/// everything before that marker; a name that never had one is left alone.
pub fn plain_name(remembered: &str) -> String {
    match remembered.find(" · version ") {
        Some(at) => remembered[..at].trim_end().to_string(),
        None => remembered.to_string(),
    }
}

/// Who is signed in, as the window sees it.
#[derive(Clone, Debug, Default)]
pub struct Standing {
    pub base: String,
    /// What the company calls this installation.
    pub name: String,
    /// Where this server also answers from outside the shop, when it has
    /// said so. Learned from the health answer and kept with the rest of
    /// what a seat remembers about its server.
    pub reachable_at: Option<String>,
    pub who: Option<Arc<User>>,
    pub projects: Vec<Project>,
    pub sets: Vec<DrawingSet>,
    pub chests: Vec<Chest>,
    /// Everybody with an account here, as the server last listed them.
    /// Administrators only; empty for everybody else because the server
    /// refuses the question rather than answering it thinly.
    pub people: Vec<hub::User>,
    /// The plugins the office hands out, as the server last listed them.
    pub plugins: Vec<hub::PluginInfo>,
    pub looking_at: Option<String>,
    pub busy: Option<String>,
    /// An update is on offer. Nothing is installed mid-session.
    pub update: Option<Release>,
    /// A version that has been put in place and takes over at the next start.
    pub update_ready: Option<String>,
    /// Why the last update on offer was not installed, when it was not.
    pub update_refused: Option<String>,
    /// The server was still fetching a new version when it last answered, so
    /// it is asked again in a minute or two rather than half an hour.
    pub update_looking: bool,
    /// How many times in a row the kept sign-in couldn't reach the server.
    pub resume_tries: u32, // WHAT: failed tries so far. WHY: each wait is longer than the last
    pub turned_away: Option<String>, // WHAT: the office server's device gate turned this computer away, in its words. WHY: 0.7.2: the panel offers "Update Excalibur View" there
    /// When to try the kept sign-in again, while the server isn't answering.
    pub resume_at: Option<std::time::Instant>, // WHAT: the next try, if one is due. WHY: a seat reconnects by itself once the network is back
    pub pinned_to: Option<String>,
    /// The office's Excalibur View Office license, as the server last said.
    /// `None` until it has said, and from a server older than licensing.
    pub license: Option<hub::license::Standing>,
}

impl Standing {
    pub fn signed_in(&self) -> bool {
        self.who.is_some()
    }

    /// The kept sign-in couldn't reach the server: books the next try and
    /// says how long until it. The server, its name and the sign-in are left
    /// exactly as they are.
    pub fn cannot_reach(&mut self, now: std::time::Instant, random: u64) -> std::time::Duration {
        self.resume_tries = self.resume_tries.saturating_add(1); // WHAT: one more failed try. WHY: the wait grows with them
        let wait = with_jitter(resume_wait(self.resume_tries), random); // WHAT: how long to wait, nudged. WHY: quick at first, gentle after, never in step with every other seat
        self.resume_at = Some(now + wait); // WHAT: the next try. WHY: the window makes it when due
        wait
    }

    /// What to do about a booked try of the kept sign-in, this frame.
    /// While the sign-in window is open the try stays booked, so closing the
    /// window without signing in brings the retries back.
    pub fn resume_step(&mut self, signing_in: bool, now: std::time::Instant) -> ResumeStep {
        let Some(due) = self.resume_at else { return ResumeStep::Nothing }; // WHAT: no try booked. WHY: nothing to do
        if self.who.is_some() {
            self.resume_at = None; // WHAT: no more tries. WHY: already signed in
            return ResumeStep::Nothing;
        }
        if signing_in {
            return ResumeStep::Nothing; // WHAT: held, still booked. WHY: the person is signing in by hand; security review L2: the retries come back if they close the window
        }
        if now < due {
            return ResumeStep::Wait(due - now); // WHAT: not yet. WHY: woken then
        }
        self.resume_at = None; // WHAT: this try taken. WHY: the answer books the next one if it's needed
        ResumeStep::Now
    }
}

/// What [`Standing::resume_step`] says to do.
#[derive(Debug, PartialEq, Eq)]
pub enum ResumeStep {
    Nothing, // WHAT: nothing this frame. WHY: none booked, signed in, or the sign-in window is open
    Wait(std::time::Duration), // WHAT: wake again after this. WHY: an untouched window isn't redrawn otherwise
    Now, // WHAT: try the kept sign-in now. WHY: its wait is over
}

/// The status line while the server isn't answering.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn cannot_reach_words(server: &str) -> String {
    format!("Can't reach {server}. Your sign-in is kept; nothing syncs until it reconnects.") // WHAT: what is happening and what it means. WHY: security review L2: plain, and no promise of a retry that may not come
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_roaming_device_key_is_moved_once_and_never_over_a_local_one() {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()); // WHAT: a fresh name. WHY: tests run side by side
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch").join(format!("key-move-{n}-{}", std::process::id())); // WHAT: a fresh folder under the build's own. WHY: never a shared temporary folder
        let (roaming, local) = (base.join("roaming"), base.join("local")); // WHAT: the two places. WHY: as on Windows
        std::fs::create_dir_all(&roaming).unwrap(); // WHAT: made. WHY: the old key goes in it
        std::fs::write(roaming.join(hub::keystore::FILE), b"sealed key").unwrap(); // WHAT: an earlier build's key. WHY: to be moved
        assert!(super::move_key_once(&roaming, &local).unwrap(), "moved"); // WHAT: moved. WHY: none in the local place
        assert_eq!(std::fs::read(local.join(hub::keystore::FILE)).unwrap(), b"sealed key"); // WHAT: the same key. WHY: the computer keeps its approval
        assert!(!roaming.join(hub::keystore::FILE).exists(), "gone from the roaming place"); // WHAT: removed. WHY: it never follows the profile
        assert!(!super::move_key_once(&roaming, &local).unwrap(), "once"); // WHAT: nothing more. WHY: moved before
        std::fs::write(roaming.join(hub::keystore::FILE), b"another").unwrap(); // WHAT: a key back in the roaming place. WHY: never over the local one
        assert!(!super::move_key_once(&roaming, &local).unwrap(), "a local key is never replaced"); // WHAT: not moved. WHY: never replaced
        assert_eq!(std::fs::read(local.join(hub::keystore::FILE)).unwrap(), b"sealed key"); // WHAT: unchanged. WHY: likewise
        let _ = std::fs::remove_dir_all(&base); // WHAT: tidied. WHY: a test leaves nothing
    }

    #[test]
    fn a_remembered_name_loses_the_version_older_seats_saved_with_it() {
        assert_eq!(super::plain_name("Example steel Shop Server · version 0.6.3"), "Example steel Shop Server");
        assert_eq!(super::plain_name("Example steel Shop Server"), "Example steel Shop Server");
        assert_eq!(super::plain_name("Smith · Sons"), "Smith · Sons");
        assert_eq!(super::plain_name(""), "");
    }

    use super::*;

    #[test]
    fn a_name_with_awkward_characters_in_it_still_makes_a_filename() {
        assert_eq!(safe("S-200 / Foundation"), "S-200 - Foundation");
        assert_eq!(safe("../../etc/passwd"), "------etc-passwd");
        assert!(!safe("a\\b:c*d?e").contains(['\\', ':', '*', '?']));
    }

    #[test]
    fn a_very_long_name_is_cut_rather_than_refused() {
        let long = "W".repeat(500);
        assert!(safe(&long).len() <= 60);

    }

    #[test]
    fn a_tool_chest_or_plugin_named_like_a_windows_device_is_kept_as_a_file() {
        for device in ["NUL", "con", "COM1", "Lpt9", "aux", "PRN", "com\u{b9}"] {
            assert!(safe(device).starts_with('_'), "{device} -> {}", safe(device)); // WHAT: a device's name made a file's. WHY: a tool chest the server names `NUL` was written to the null device on Windows, and `CON` to the console.
        }
        assert_eq!(safe("Connections"), "Connections", "a name that only starts like one is left alone");
    }

    #[test]
    fn what_is_remembered_about_a_server_is_never_a_password() {
        let remembered = Remembered {
            base: "https://drawings.example.com".into(),
            token: "abc123".into(),
            name: "Example Steel".into(),
            user: "Sam".into(),
            reachable_at: None,
        };
        let text = serde_json::to_string(&remembered).unwrap();
        assert!(!text.contains("password"));
        let back: Remembered = serde_json::from_str(&text).unwrap();
        assert_eq!(back, remembered);
    }


    #[test]
    fn a_seat_only_falls_back_to_an_address_the_server_gave_it() {
        // Nobody types this. A seat learns the outside address while it is on
        // the inside, from the server's own health answer, or it has none --
        // which is the ordinary case and not a problem.
        let plain = Remembered {
            base: "http://192.168.1.20:8714".into(),
            token: "abc123".into(),
            name: "Example Steel".into(),
            user: "Sam".into(),
            reachable_at: None,
        };
        assert!(plain.reachable_at.is_none());

        // And one that was given one keeps it across a restart, or the
        // estimator in the truck is back to typing addresses.
        let away = Remembered {
            reachable_at: Some("drawings.example.com".into()),
            ..plain.clone()
        };
        let back: Remembered = serde_json::from_str(&serde_json::to_string(&away).unwrap()).unwrap();
        assert_eq!(back.reachable_at.as_deref(), Some("drawings.example.com"));
    }

    #[test]
    fn an_older_server_that_says_nothing_about_an_outside_address_still_reads() {
        // Most servers have not turned remote access on, and older ones do
        // not know the field exists. Neither may stop a seat signing in.
        let text = r#"{"base":"http://192.168.1.20:8714","token":"t","name":"Example Steel","user":"Sam"}"#;
        let remembered: Remembered = serde_json::from_str(text).unwrap();
        assert!(remembered.reachable_at.is_none());
    }
    #[test]
    fn nobody_is_signed_in_to_begin_with() {
        assert!(!Standing::default().signed_in());
    }

    // ---- a kept sign-in, reopened (a field iPad, 2026-11-13) ------------------

    fn problem(word: &str) -> hub::client::Trouble {
        hub::client::Trouble::Refused(hub::Problem::new(word, format!("said {word}"))) // WHAT: a refusal with the server's word. WHY: as the client reads one
    }

    #[test]
    fn a_server_that_does_not_answer_keeps_the_sign_in_and_tries_again() {
        let mut went = Resuming::default(); // WHAT: a resume under way. WHY: as the worker keeps it
        assert!(!went.open_failed(hub::client::Trouble::Unreachable("nothing answered".into()), false), "the next address is tried"); // WHAT: the shop's address is down. WHY: the outside one may answer
        assert!(!went.open_failed(hub::client::Trouble::Unreachable("dns".into()), false)); // WHAT: the outside one too. WHY: a tunnel still reconnecting
        assert!(matches!(went.told(), Some(Told::Unreachable { .. })), "never SignedOut"); // WHAT: kept and retried. WHY: SignedOut is what wiped prefs.server
    }

    #[test]
    fn a_dropped_connection_or_a_gate_in_between_on_me_keeps_the_sign_in() {
        for e in [hub::client::Trouble::Unreachable("dropped".into()), problem("server_error"), problem("forbidden"), hub::client::Trouble::Unreadable("a login page".into())] {
            let mut went = Resuming::default(); // WHAT: a fresh resume. WHY: one failure each
            assert!(!went.me_failed(&e), "{e} doesn't end the tries"); // WHAT: not a refusal of the token. WHY: kept
            assert!(matches!(went.told(), Some(Told::Unreachable { .. })), "{e} keeps the sign-in"); // WHAT: retried. WHY: only a 401 forgets
        }
    }

    #[test]
    fn a_401_forgets_the_sign_in() {
        let mut went = Resuming::default(); // WHAT: a resume under way. WHY: as the worker keeps it
        assert!(!went.open_failed(hub::client::Trouble::Unreachable("down".into()), false)); // WHAT: one address down first. WHY: a 401 still wins over it
        assert!(went.me_failed(&problem("unauthorised")), "a refused token is sent nowhere else"); // WHAT: the 401. WHY: stop at once
        assert!(matches!(went.told(), Some(Told::SignedOut)), "forgotten"); // WHAT: SignedOut. WHY: the server ended the sign-in
    }

    #[test]
    fn a_gate_that_turns_away_a_computer_it_let_in_offers_the_update() {
        let mut went = Resuming::default(); // WHAT: a resume under way. WHY: as the worker keeps it
        assert!(went.me_failed(&problem("device_unknown")), "nothing else is tried"); // WHAT: the gate's 401 on /me. WHY: the same server at every address
        assert!(matches!(went.told(), Some(Told::TurnedAway { .. })), "the update is offered, not Not connected"); // WHAT: TurnedAway. WHY: 0.7.2
        assert!(turned_away("device_unknown") && turned_away("unauthorised") && !turned_away("server_error"), "the feed is asked only when the server turned this computer away"); // WHAT: the words that send the update check to the feed. WHY: a server that is just down is asked again later
    }

    #[test]
    fn a_pinned_server_showing_another_certificate_is_still_refused() {
        let changed = problem("certificate_changed"); // WHAT: what hub::secure says for a changed certificate. WHY: the refusal kept exactly
        let mut went = Resuming::default(); // WHAT: a resume. WHY: one failure
        assert!(!went.open_failed(changed, true)); // WHAT: refused, as before (Refused never stopped the loop; nothing else is in it for a pinned server). WHY: unchanged
        match went.told() {
            Some(Told::Trouble(why)) => assert_eq!(why, "said certificate_changed"), // WHAT: said in words. WHY: a person compares the pins
            _ => panic!("a changed certificate must be refused, never retried or signed out"),
        }
        let mut went = Resuming::default(); // WHAT: a damaged pin record. WHY: the other pinned refusal
        assert!(went.open_failed(hub::client::Trouble::Unreadable("damaged".into()), true), "nothing else is tried"); // WHAT: stops. WHY: as before
        assert!(matches!(went.told(), Some(Told::Trouble(_)))); // WHAT: said. WHY: as before
        let mut went = Resuming::default(); // WHAT: the pinned server simply off. WHY: the one pinned case that now retries
        assert!(went.open_failed(hub::client::Trouble::Unreachable("off".into()), true), "the sign-in still goes nowhere else"); // WHAT: stops. WHY: a pinned sign-in is tried nowhere else
        assert!(matches!(went.told(), Some(Told::Unreachable { .. }))); // WHAT: kept, retried. WHY: off isn't refused
    }

    #[test]
    fn another_server_or_waiting_for_approval_is_never_a_sign_out() {
        let mut went = Resuming::default(); // WHAT: a different server at the address. WHY: a person decides
        went.open_failed(hub::client::Trouble::NewServer { seen: "x".into(), message: "another server".into() }, false); // WHAT: refused. WHY: never quietly re-pinned
        assert!(matches!(went.told(), Some(Told::Trouble(_)))); // WHAT: said. WHY: a person acts on it
        let mut went = Resuming::default(); // WHAT: the device check didn't answer. WHY: as on a reconnecting tunnel
        went.not_admitted(Stop::Unreachable("dropped".into())); // WHAT: not reached. WHY: retried
        assert!(matches!(went.told(), Some(Told::Unreachable { .. }))); // WHAT: kept. WHY: likewise
        let went = Resuming { refused: Some(String::new()), ..Resuming::default() }; // WHAT: waiting for an admin. WHY: the waiting screen is open
        assert!(went.told().is_none()); // WHAT: nothing more said. WHY: unchanged
    }

    #[test]
    fn the_wait_between_tries_grows_and_stops_at_five_minutes() {
        let waits: Vec<u64> = (1..=9).map(|n| resume_wait(n).as_secs()).collect(); // WHAT: the first nine waits. WHY: checked as a whole
        assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300, 300]); // WHAT: doubling, capped. WHY: quick at first, gentle after
        assert_eq!(resume_wait(u32::MAX).as_secs(), 300); // WHAT: never overflows. WHY: a seat offline for days
        let mut standing = Standing { base: "https://office.example.com".into(), name: "Example Steel".into(), ..Standing::default() }; // WHAT: a seat with its kept server. WHY: as at start-up
        let now = std::time::Instant::now(); // WHAT: now. WHY: the try is booked from it
        assert_eq!(standing.cannot_reach(now, 0).as_secs(), 5); // WHAT: the first wait. WHY: quick while a tunnel reconnects
        assert_eq!(standing.cannot_reach(now, 0).as_secs(), 10); // WHAT: the second. WHY: doubled
        assert_eq!(standing.resume_at, Some(now + std::time::Duration::from_secs(10))); // WHAT: booked. WHY: the window tries then
        assert_eq!(standing.base, "https://office.example.com", "the server is kept"); // WHAT: untouched. WHY: never forgotten for not answering
        assert_eq!(standing.name, "Example Steel"); // WHAT: untouched. WHY: likewise
    }

    /// A stand-in server that answers every request with `reply`, `times` times.
    fn answering(reply: &'static str, times: usize) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); // WHAT: any free port on this machine. WHY: nothing leaves it
        let port = listener.local_addr().unwrap().port(); // WHAT: its port. WHY: the address handed back
        std::thread::spawn(move || {
            for stream in listener.incoming().take(times).flatten() {
                let mut stream = stream; // WHAT: one connection. WHY: answered once
                let mut buf = [0u8; 4096]; // WHAT: room for the request. WHY: read before answering, as a server does
                let _ = stream.read(&mut buf); // WHAT: the request, unread beyond this. WHY: the answer is the same whatever it was
                let _ = stream.write_all(reply.as_bytes()); // WHAT: the fixed answer. WHY: what the test is about
            }
        });
        format!("http://127.0.0.1:{port}") // WHAT: its address. WHY: for the client
    }

    #[test]
    fn a_real_401_from_the_server_is_what_forgets_and_nothing_else_is() {
        let ours = "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: 51\r\nConnection: close\r\n\r\n{\"error\":\"unauthorised\",\"message\":\"Sign in first.\"}"; // WHAT: the server's own 401. WHY: what a signed-out token gets
        let bare = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"; // WHAT: a 401 with no words. WHY: read as the same
        let gate = "HTTP/1.1 403 Forbidden\r\nContent-Type: text/html\r\nContent-Length: 7\r\nConnection: close\r\n\r\nBlocked"; // WHAT: a VPN's own block page. WHY: not about the token
        let busy = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"; // WHAT: a server starting up. WHY: not about the token
        for (reply, forgets) in [(ours, true), (bare, true), (gate, false), (busy, false)] {
            let address = answering(reply, 1); // WHAT: the stand-in. WHY: one answer
            let e = Client::new(&address).with_token("kept-token").me().expect_err("refused"); // WHAT: /me with the kept token. WHY: exactly what Resume asks
            assert_eq!(token_rejected(&e), forgets, "{reply:?} gave {e}"); // WHAT: forgotten only on a 401. WHY: a field iPad reopening before its VPN is back
        }
    }

    #[test]
    fn reopening_with_the_server_unreachable_keeps_the_sign_in() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(); // WHAT: a port that was free a moment ago and is closed now. WHY: nothing answers there
        let link = start(egui::Context::default()); // WHAT: the real worker. WHY: the whole Resume path, not a copy of it
        let _ = link.to.send(Ask::Resume { base: format!("http://127.0.0.1:{port}"), token: "kept-token".into(), reachable_at: Some(format!("https://127.0.0.1:{port}")) }); // WHAT: a kept sign-in, both addresses down. WHY: an iPad before its VPN is back
        let said = link.from.recv_timeout(std::time::Duration::from_secs(60)).expect("an answer"); // WHAT: what the window is told. WHY: SignedOut there wiped the kept server
        assert!(matches!(said, Told::Unreachable { .. }), "an unreachable server must never sign the person out"); // WHAT: kept, retried. WHY: the bug
        let _ = link.to.send(Ask::Quit); // WHAT: the worker stops. WHY: tidy
    }

    #[test]
    fn a_kept_sign_in_is_only_retried_by_itself_for_a_pinned_server() {
        for pinned in [true, false] {
            let mut went = Resuming { pinned, ..Resuming::default() }; // WHAT: a resume, pinned or not. WHY: both cases
            went.open_failed(hub::client::Trouble::Unreachable("off".into()), pinned); // WHAT: not answering. WHY: the retry case
            match went.told() {
                Some(Told::Unreachable { retry, .. }) => assert_eq!(retry, pinned, "retried by itself only when pinned"), // WHAT: the flag. WHY: security review L1
                _ => panic!("not answering is never a sign-out"),
            }
        }
    }

    #[test]
    fn a_kept_sign_in_that_would_make_a_first_contact_opens_the_sign_in_window_instead() {
        let mut went = Resuming::default(); // WHAT: a resume of a server this computer holds no pin for. WHY: the first-contact case
        let first = hub::client::Trouble::Refused(hub::Problem::new(hub::secure::FIRST_CONTACT, "sign in to link it")); // WHAT: what open_with says when stopped. WHY: as hub gives it
        assert!(went.open_failed(first, false), "nothing else is tried with the kept sign-in"); // WHAT: stops. WHY: the token goes nowhere
        match went.told() {
            Some(Told::SignInAgain { why }) => assert_eq!(why, "sign in to link it"), // WHAT: the sign-in window, with the reason. WHY: security review L1
            _ => panic!("a first contact must ask for a sign-in, never send the kept token or sign out"),
        }
    }

    #[test]
    fn closing_the_sign_in_window_brings_the_retries_back() {
        let now = std::time::Instant::now(); // WHAT: now. WHY: the steps are timed from it
        let mut standing = Standing::default(); // WHAT: a seat whose server isn't answering. WHY: a try is booked
        let wait = standing.cannot_reach(now, 0); // WHAT: the first try booked. WHY: 5 s
        assert_eq!(standing.resume_step(true, now + wait), ResumeStep::Nothing, "held while the sign-in window is open"); // WHAT: nothing. WHY: the person is signing in by hand
        assert!(standing.resume_at.is_some(), "still booked"); // WHAT: kept. WHY: security review L2: it used to be thrown away here
        assert_eq!(standing.resume_step(false, now), ResumeStep::Wait(wait), "window closed early: waits out the rest"); // WHAT: the rest of the wait. WHY: woken then
        assert_eq!(standing.resume_step(false, now + wait), ResumeStep::Now, "window closed: the try comes back"); // WHAT: tried. WHY: the retries resume by themselves
        assert_eq!(standing.resume_step(false, now + wait), ResumeStep::Nothing, "taken once"); // WHAT: nothing more. WHY: the answer books the next
        standing.cannot_reach(now, 0); // WHAT: booked again. WHY: a signed-in seat next
        standing.who = Some(Arc::new(User { id: "u1".into(), name: "Sam".into(), email: "sam@example.com".into(), role: hub::Role::Estimator })); // WHAT: signed in. WHY: no more tries
        assert_eq!(standing.resume_step(false, now + wait * 4), ResumeStep::Nothing); // WHAT: nothing. WHY: signed in
        assert!(standing.resume_at.is_none(), "cleared once signed in"); // WHAT: cleared. WHY: done
    }

    #[test]
    fn the_wait_is_nudged_by_up_to_a_fifth_and_no_more() {
        let wait = std::time::Duration::from_secs(10); // WHAT: a ten-second wait. WHY: easy numbers
        assert_eq!(with_jitter(wait, 0), wait); // WHAT: no nudge. WHY: the floor
        assert_eq!(with_jitter(wait, 2000), wait + std::time::Duration::from_secs(2)); // WHAT: the most. WHY: a fifth
        assert!((0..1000).map(|_| with_jitter(wait, random())).all(|w| w >= wait && w <= wait + std::time::Duration::from_secs(2)), "always within a fifth"); // WHAT: many random nudges. WHY: never shorter, never more than a fifth longer
        assert!((0..50).map(|_| with_jitter(wait, random())).collect::<std::collections::HashSet<_>>().len() > 1, "and really spread"); // WHAT: not all the same. WHY: security review L5
        assert_eq!(cannot_reach_words("Example Steel"), "Can't reach Example Steel. Your sign-in is kept; nothing syncs until it reconnects."); // WHAT: the status line. WHY: security review L2's words
    }

    #[test]
    fn a_pinned_or_https_server_is_retried_by_itself_and_plain_http_is_not() {
        assert!(retries_by_itself("http://192.168.1.10:8714", true), "pinned"); // WHAT: the office's pinned server. WHY: retried
        assert!(retries_by_itself("https://drawings.example.com", false), "https, checked by its authority"); // WHAT: a saved https address. WHY: retried (coordinator's decision)
        assert!(retries_by_itself(" HTTPS://Drawings.example.com", false), "however it was typed"); // WHAT: case and spaces. WHY: the same address
        assert!(!retries_by_itself("http://192.168.1.10:8714", false), "plain http with no pin"); // WHAT: never pinned. WHY: never retried by itself
        assert!(!retries_by_itself("http://https.example.com", false), "https only as a name"); // WHAT: the scheme decides. WHY: not fooled by a host name
    }
}

