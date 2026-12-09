//! The Office Server in Excalibur's cloud (docs/CLOUD-HOSTING.md).
//!
//! One company's server on its own small machine, the same program an office
//! runs in its building, switched into cloud mode with `HYPERVIEW_CLOUD=on`.
//! On that machine a web front (Caddy) answers the company's own address
//! (`acme.view.excaliburct.com`) over HTTPS and passes every request to this
//! server on 127.0.0.1. So in the cloud:
//!
//! - **Everybody is outside.** There is no office network to trust: every
//!   request counts as one from the internet (no claiming, no open joining,
//!   no upgrade grace, no device asking without a code or invitation).
//! - **Only the web front reaches it.** It listens on this machine alone and
//!   takes a request only when the front says it came in over HTTPS; anything
//!   else is answered 426 before a byte of its body is read.
//! - **Each caller is counted by its own address**: the last `X-Forwarded-For`
//!   entry, the one the front itself added. A header a caller can pass straight
//!   through (`CF-Connecting-IP`, `X-Real-IP`) is never believed, so nobody can
//!   name a new address with each guess.
//! - **A join code always runs out** (seven days unless an administrator says
//!   otherwise, ninety at most), and joining is by code or invitation only.
//! - **No broadcast and no tunnel**: the machine has its own public address.
//! - **The server never replaces itself.** A signed server update it is given
//!   is checked and left for root (`deploy/cloud/apply-update.sh`), which checks
//!   the signature again against its own copy of the release key, puts it in,
//!   proves it answers and goes back if it doesn't.

use std::path::{Path, PathBuf}; // WHAT: folders and files. WHY: the staging folder and root's state folder

use axum::http::{header, HeaderMap, HeaderValue, StatusCode}; // WHAT: headers and status codes. WHY: the HTTPS-only door and its mark
use axum::response::{IntoResponse, Response}; // WHAT: an answer. WHY: the door answers 426 itself

use crate::api::{Server, Shared}; // WHAT: the server's state. WHY: the door and the start read its settings

/// How many days a join code lasts when nobody said, on any server.
pub const CODE_DAYS: u32 = 7; // WHAT: a week. WHY: long enough to hand round an office, short enough that a code in an old group chat stops working (Creede's brief, 2026-12-09)

/// The longest a join code may last on a server in the cloud.
pub const LONGEST_CODE_DAYS: u32 = 90; // WHAT: about three months. WHY: the longest choice the Office panel offers; a code that never runs out is refused there

/// How many days an invitation lasts when nobody said.
pub const INVITE_DAYS: u32 = 7; // WHAT: a week. WHY: an invitation is sent to be used now, and a forwarded one should die soon

/// The longest an invitation may last.
pub const LONGEST_INVITE_DAYS: u32 = 30; // WHAT: a month. WHY: anybody who hasn't joined in a month can be sent a new one

/// The most invitations that may wait, unused and not run out, at once.
pub const MOST_INVITES_WAITING: usize = 200; // WHAT: two hundred. WHY: far more than an office invites at once; the list can't be grown without end

/// The header the web front sets to the scheme the caller used.
const FORWARDED_PROTO: &str = "x-forwarded-proto"; // WHAT: Caddy sets it, ignoring any copy the caller sent. WHY: the only word on whether the caller's connection was encrypted

/// The header the web front adds the caller's address to.
const FORWARDED_FOR: &str = "x-forwarded-for"; // WHAT: Caddy sets it to the caller's own address, ignoring any copy the caller sent. WHY: each caller is counted by its own address

/// How long browsers are told to use HTTPS only for this address.
const STRICT: &str = "max-age=31536000"; // WHAT: a year. WHY: once a browser has met the server over HTTPS, it never tries plain HTTP there

/// The folder, inside the data folder, a server update waits in for root.
pub const STAGE: &str = "server-update"; // WHAT: `<data>/server-update`. WHY: the server's own folder; root reads it as the server's account, never as root

/// A busy marker older than this is from a run that was killed.
const BUSY_FOR_AT_MOST: std::time::Duration = std::time::Duration::from_secs(15 * 60); // WHAT: fifteen minutes. WHY: as Roundtable's: a killed run never stops updates for good

/// The largest root's outcome file read for Fleet's report.
const LONGEST_OUTCOME: u64 = 4096; // WHAT: 4 KiB. WHY: root writes one short line; anything bigger is not root's

/// Refuses settings a server in the cloud must not start with. Called before
/// anything is listened on.
///
/// # Errors
///
/// When the cloud switch doesn't read, when the server would listen anywhere
/// but this machine, when it would serve its own HTTPS, or when the
/// maintenance key's fingerprint isn't one.
pub fn check_start(config: &crate::Config) -> anyhow::Result<()> {
    if let Err(v) = &config.cloud {
        anyhow::bail!("HYPERVIEW_CLOUD is {v:?}; it takes on or off"); // WHAT: refused. WHY: a typo in the switch that decides who is outside is found now
    }
    if let Some(digest) = &config.maintenance_key_sha256 {
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            anyhow::bail!("HYPERVIEW_MAINTENANCE_KEY_SHA256 isn't a SHA-256 (64 hex digits); set it with the secrets tool");
            // WHAT: refused. WHY: a fingerprint that can never match would shut Fleet out without a word
        }
    }
    if !config.in_the_cloud() {
        return Ok(()); // WHAT: an office's own server. WHY: nothing more to check
    }
    if !config.listen.ip().is_loopback() {
        anyhow::bail!(
            "in the cloud the server listens on this machine only (HYPERVIEW_LISTEN=127.0.0.1:8714), not {}; the web front answers the internet",
            config.listen
        ); // WHAT: refused. WHY: anything that reached it without the front would skip HTTPS and be counted by the front's address
    }
    if config.tls {
        anyhow::bail!("in the cloud the web front ends HTTPS; HYPERVIEW_TLS must be off");
        // WHAT: refused. WHY: a certificate nobody sees would only confuse the pin a request is signed for
    }
    Ok(())
}

/// What a server in the cloud fixes once as it starts: a join code that never
/// runs out is given a week, and open joining becomes closed. Both written in
/// the audit log.
pub fn begin(server: &Server) {
    if !server.config.in_the_cloud() {
        return; // WHAT: an office's own server. WHY: nothing changes under it
    }
    let how = server
        .store
        .setting(crate::api::settings::JOINING)
        .ok()
        .flatten()
        .unwrap_or_default(); // WHAT: how people join now. WHY: open joining has no place on the internet
    if how == "open" {
        let _ = server
            .store
            .set_setting(crate::api::settings::JOINING, "closed"); // WHAT: closed. WHY: in the cloud, people join with a code or an invitation
        crate::api::record(
            server,
            &crate::audit::Entry::new(crate::audit::action::CHANGED_JOINING, "the server")
                .saying("joining was open; a server in the cloud takes nobody without a code or an invitation, so it is closed now"),
        ); // WHAT: written. WHY: every change to how people get in is in the audit log
    }
    let code = server
        .store
        .setting(crate::api::settings::JOIN_CODE)
        .ok()
        .flatten()
        .unwrap_or_default(); // WHAT: the join code, if any. WHY: only a code that exists is given a date
    if !code.trim().is_empty() && crate::api::join_runs_out(server).is_none() {
        // WHAT: any code kept with no date, whether joining is by code now or not. WHY: review L3: a closed server's old code would come back undated the day joining is set to code
        let until = crate::api::in_days(CODE_DAYS); // WHAT: a week from now. WHY: the default life of a code
        let _ = server
            .store
            .set_setting(crate::api::settings::JOIN_UNTIL, &until); // WHAT: kept. WHY: the join route reads it
        crate::api::record(
            server,
            &crate::audit::Entry::new(crate::audit::action::CHANGED_JOINING, "the server")
                .saying(format!("the join code never ran out; a server in the cloud gives it {CODE_DAYS} days, until {until}")),
        ); // WHAT: written. WHY: likewise
    }
}

/// The address a request through the web front came from: the last
/// `X-Forwarded-For` entry, which the front itself added, when the request came
/// from this machine; otherwise the socket's own. Never `CF-Connecting-IP`,
/// `X-Real-IP` or an earlier entry: the front passes those through as the
/// caller wrote them.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn address_of(peer: Option<std::net::SocketAddr>, headers: &HeaderMap) -> String {
    let Some(peer) = peer else {
        return String::new(); // WHAT: nothing known. WHY: as `api::address_of`
    };
    if peer.ip().to_canonical().is_loopback() {
        let forwarded = headers
            .get_all(FORWARDED_FOR)
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok()); // WHAT: the last X-Forwarded-For line, only if it reads as text. WHY: the front adds the caller's address at the end; an earlier line is never used in its place
        if let Some(ip) = forwarded
            .and_then(|v| v.rsplit(',').next())
            .and_then(|last| last.trim().parse::<std::net::IpAddr>().ok())
        {
            return ip.to_canonical().to_string(); // WHAT: the caller, as the front saw it. WHY: the only address on the request a caller can't choose
        }
    }
    peer.ip().to_canonical().to_string() // WHAT: the machine that connected. WHY: a request that didn't come through the front is refused anyway (`https_only`)
}

/// The door every request to a server in the cloud passes first: only one the
/// web front on this machine passed on, saying it came in over HTTPS. Anything
/// else is answered 426 unread. Every answer carries Strict-Transport-Security.
/// A server not in the cloud passes everything on untouched.
pub async fn https_only(
    axum::extract::State(server): axum::extract::State<Shared>,
    connected: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if !server.config.in_the_cloud() {
        return next.run(request).await; // WHAT: an office's own server. WHY: its own HTTPS rules hold (crate::tls)
    }
    let from_here = connected
        .is_some_and(|axum::extract::ConnectInfo(at)| at.ip().to_canonical().is_loopback()); // WHAT: whether this machine made the connection. WHY: only the front on this machine passes requests on
    if !from_here || !came_in_encrypted(request.headers()) {
        let mut refused = (
            StatusCode::UPGRADE_REQUIRED,
            axum::Json(hub::Problem::new(
                "https_only",
                "This server answers over HTTPS only. Use its https:// address.",
            )),
        )
            .into_response(); // WHAT: 426 with words. WHY: nothing of the request was read, and the caller is told how to reach it
        refused
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close")); // WHAT: the connection ends here. WHY: a body sent with the request is never read
        return refused;
    }
    let mut answer = next.run(request).await; // WHAT: the route's own answer. WHY: marked on its way out
    answer.headers_mut().insert(
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static(STRICT),
    ); // WHAT: HTTPS only, for a year. WHY: a browser never tries this address over plain HTTP again
    answer
}

/// Whether the web front said the caller's own connection was HTTPS: the
/// last `X-Forwarded-Proto` value is `https`, and the front added the caller's
/// address (`X-Forwarded-For`), which it does to every request it passes on.
fn came_in_encrypted(headers: &HeaderMap) -> bool {
    let proto = headers
        .get_all(FORWARDED_PROTO)
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .map(|v| v.trim().to_ascii_lowercase()); // WHAT: the scheme the front last wrote. WHY: the front replaces whatever the caller sent
    proto.as_deref() == Some("https") && headers.contains_key(FORWARDED_FOR) // WHAT: HTTPS, through the front. WHY: both, or it is refused
}

// ---- a server update, for root to put in ---------------------------------------

/// Whether `release` is this server's own next version for root to put in:
/// in the cloud, the server's own platform, newer than what runs, not the
/// version this office was rolled back from, and covered by its licence.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn wants(server: &Server, release: &hub::update::Release) -> bool {
    server.config.in_the_cloud()
        && release.platform == hub::feed::SERVER_PLATFORM
        && hub::update::newer(&release.version, crate::VERSION)
        && !crate::kept::held_back(&server.store, &release.version)
        && above_roots_floor(&server.config.cloud_update_state, &release.version)
        && crate::license::covers(server, &release.published) // WHAT: every condition. WHY: as the Windows service takes its own update (crate::updates)
}

/// Whether `version` is newer than the version root last rolled back from
/// (`refused` in root's folder), or there is none. Root refuses anything at or
/// below it, so the server doesn't download and stage it again and again.
fn above_roots_floor(state: &Path, version: &str) -> bool {
    match std::fs::symlink_metadata(state.join("refused")) {
        Ok(meta) if meta.is_file() && meta.len() <= 64 => {
            match std::fs::read_to_string(state.join("refused")) {
                Ok(floor) => floor.trim().is_empty() || hub::update::newer(version, floor.trim()), // WHAT: newer than the floor, or no floor written. WHY: below
                Err(_) => true, // WHAT: a floor that doesn't read. WHY: root checks again anyway
            }
        } // WHAT: newer than root's floor, or root wrote none that reads. WHY: root checks again anyway; this only saves a pointless download
        _ => true, // WHAT: no floor. WHY: nothing was rolled back
    }
}

/// Leaves a server update, whose signature the caller has already checked
/// against the keys built in, for root to put in: the program, the exact
/// signed message and its signature, then `apply.request` last, all in
/// `<data>/server-update/`. One request waits at a time, and none is left
/// while root is busy.
///
/// # Errors
///
/// When another update is still waiting or root is busy with one, or a file
/// can't be written; nothing is left half written.
pub fn stage_for_root(
    data: &Path,
    state: &Path,
    release: &hub::update::Release,
    program: &[u8],
) -> Result<(), String> {
    use base64::Engine as _; // WHAT: base64 for the signature. WHY: root reads it with base64 -d
    let staging = data.join(STAGE); // WHAT: the staging folder. WHY: the server's own
    if root_is_busy(state, std::time::SystemTime::now()) {
        return Err(
            "root is putting in another update; this one is taken the next time it is offered"
                .into(),
        ); // WHAT: refused. WHY: one at a time
    }
    if staging.join("apply.request").exists() {
        return Err("another server update is still waiting for root".into()); // WHAT: refused. WHY: one request waits at a time
    }
    let signature = hub::update::unhex(&release.signature)
        .filter(|s| s.len() == 64)
        .ok_or("the update's signature isn't readable")?; // WHAT: the 64 signature bytes. WHY: Ed25519; anything else is refused here, before root is asked
    std::fs::create_dir_all(&staging)
        .map_err(|e| format!("could not make {}: {e}", staging.display()))?; // WHAT: the folder. WHY: made on first use
    let write = |name: &str, bytes: &[u8]| -> Result<(), String> {
        let part = staging.join(format!("{name}.part")); // WHAT: written aside first. WHY: root never reads a half-written file
        let _ = std::fs::remove_file(&part); // WHAT: a leftover from a killed run. WHY: written fresh
        write_private(&part, bytes)
            .map_err(|e| format!("could not write {}: {e}", part.display()))?; // WHAT: the bytes, the server's account's only. WHY: nobody else on the machine reads or swaps them
        std::fs::rename(&part, staging.join(name))
            .map_err(|e| format!("could not put {name} in place: {e}")) // WHAT: in place, whole. WHY: never half there
    };
    write("program", program)?; // WHAT: the new server program. WHY: root checks its size and SHA-256 against the signed message
    write("release.msg", &release.signing_payload())?; // WHAT: exactly the bytes that were signed. WHY: root verifies the signature over them, and reads every value it uses from them
    write(
        "release.sig",
        base64::engine::general_purpose::STANDARD
            .encode(signature)
            .as_bytes(),
    )?; // WHAT: the signature, base64. WHY: root decodes it to the 64 bytes openssl checks
    write("apply.request", release.version.as_bytes())?; // WHAT: the request, last. WHY: root's path unit starts the install when it appears, and everything it needs is already there
    Ok(())
}

/// Writes `bytes` to a new file only this account can read (0600 on Unix).
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _; // WHAT: write_all. WHY: the bytes go in whole
    let mut options = std::fs::OpenOptions::new(); // WHAT: how the file is made. WHY: new, never through anything already there
    options.write(true).create_new(true); // WHAT: a new file. WHY: a link planted under this name is never written through
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600); // WHAT: private from its first byte. WHY: root reads it as this account; nobody else needs to
    let mut file = options.open(path)?; // WHAT: made. WHY: below
    file.write_all(bytes)?; // WHAT: the bytes. WHY: the update
    file.sync_all() // WHAT: on the disk. WHY: a power cut never leaves half a program for root
}

/// Whether root is putting an update in now: its busy marker is there and
/// fresh. A marker from a run that was killed doesn't count.
fn root_is_busy(state: &Path, now: std::time::SystemTime) -> bool {
    std::fs::metadata(state.join("busy"))
        .and_then(|m| m.modified())
        .is_ok_and(|at| now.duration_since(at).unwrap_or_default() < BUSY_FOR_AT_MOST)
    // WHAT: there, and younger than fifteen minutes. WHY: a killed run never stops updates for good
}

/// What Fleet is shown about the server's own updates in the cloud: whether
/// one waits for root, whether root is busy, root's last outcome as it wrote
/// it, and whether root's watcher is running.
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct UpdateReport {
    pub waiting: bool, // WHAT: an update staged and not yet taken by root. WHY: a request that sits there means root's watcher is stuck
    pub busy: bool, // WHAT: root is putting one in now. WHY: Fleet waits rather than pushing again
    pub last: Option<serde_json::Value>, // WHAT: root's last outcome (`last.json`), or null before the first. WHY: Fleet shows whether the last update went in or why not
    pub watcher: String, // WHAT: `active`, systemd's word, or `unknown` with no report in fifteen minutes. WHY: a stopped watcher would block updates silently
}

/// The report, for a server in the cloud; `None` anywhere else.
#[must_use] // WHAT: the answer is the point of calling it. WHY: dropping it is always a mistake
pub fn report(server: &Server) -> Option<UpdateReport> {
    if !server.config.in_the_cloud() {
        return None; // WHAT: not in the cloud. WHY: an office's server updates itself (crate::updates)
    }
    Some(report_from(
        &server.config.data,
        &server.config.cloud_update_state,
        std::time::SystemTime::now(),
    ))
}

/// The report read from the staging folder and root's state folder.
fn report_from(data: &Path, state: &Path, now: std::time::SystemTime) -> UpdateReport {
    let last = small_json(&state.join("last.json")); // WHAT: root's last outcome. WHY: shown as root wrote it
    let watch = small_json(&state.join("watch.json")); // WHAT: root's last look at its watcher. WHY: below
    let fresh = std::fs::metadata(state.join("watch.json"))
        .and_then(|m| m.modified())
        .is_ok_and(|at| now.duration_since(at).unwrap_or_default() < BUSY_FOR_AT_MOST); // WHAT: written in the last fifteen minutes. WHY: root looks every five; an old report says nothing about now
    let watcher = watch
        .as_ref()
        .and_then(|w| w.get("state"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| {
            fresh
                && !s.is_empty()
                && s.len() <= 20
                && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
        })
        .unwrap_or("unknown")
        .to_string(); // WHAT: systemd's word for the watcher, or unknown. WHY: only a plain, recent word is believed
    UpdateReport {
        waiting: data.join(STAGE).join("apply.request").exists(),
        busy: root_is_busy(state, now),
        last,
        watcher,
    }
}

/// A small JSON file root wrote, or `None` when it is missing, too big or not JSON.
fn small_json(path: &PathBuf) -> Option<serde_json::Value> {
    let meta = std::fs::symlink_metadata(path).ok()?; // WHAT: the file itself. WHY: a link is not root's file
    if !meta.is_file() || meta.len() > LONGEST_OUTCOME {
        return None; // WHAT: not a plain small file. WHY: never read whole if it is anything else
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok() // WHAT: parsed. WHY: shown as JSON
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new(); // WHAT: the headers. WHY: built from pairs
        for (name, value) in pairs {
            map.append(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            ); // WHAT: one header. WHY: appended, so a name can repeat
        }
        map
    }

    #[test]
    fn a_caller_is_counted_by_the_address_the_front_added_and_nothing_it_wrote_itself() {
        let front: std::net::SocketAddr = "127.0.0.1:50000".parse().unwrap(); // WHAT: the web front on this machine. WHY: every request comes from it
        let said = headers(&[
            ("x-forwarded-for", "10.0.0.1, 203.0.113.9"),
            ("cf-connecting-ip", "198.51.100.1"),
            ("x-real-ip", "198.51.100.2"),
        ]); // WHAT: a caller's own claims, then the front's entry. WHY: only the last entry is the front's
        assert_eq!(address_of(Some(front), &said), "203.0.113.9"); // WHAT: the front's entry. WHY: the caller chose the rest
        let two_lines = headers(&[
            ("x-forwarded-for", "10.9.9.9"),
            ("x-forwarded-for", "203.0.113.10"),
        ]); // WHAT: the header twice. WHY: the last line is the front's
        assert_eq!(address_of(Some(front), &two_lines), "203.0.113.10");
        assert_eq!(
            address_of(
                Some(front),
                &headers(&[("cf-connecting-ip", "198.51.100.1")])
            ),
            "127.0.0.1"
        ); // WHAT: no front entry, a Cloudflare claim. WHY: never believed in the cloud
        let elsewhere: std::net::SocketAddr = "192.0.2.5:4000".parse().unwrap(); // WHAT: a machine that isn't this one. WHY: its headers are its own word
        assert_eq!(address_of(Some(elsewhere), &said), "192.0.2.5");
    }

    #[test]
    fn a_last_forwarded_line_that_isnt_text_is_never_replaced_by_an_earlier_one() {
        let front: std::net::SocketAddr = "127.0.0.1:50000".parse().unwrap(); // WHAT: the web front on this machine. WHY: every request comes from it
        let mut lines = HeaderMap::new(); // WHAT: two lines, the last not text. WHY: the caller's own first line must not stand in for the front's
        lines.append(FORWARDED_FOR, HeaderValue::from_static("203.0.113.66"));
        lines.append(FORWARDED_FOR, HeaderValue::from_bytes(b"\xff\xfe").unwrap());
        assert_eq!(
            address_of(Some(front), &lines),
            "127.0.0.1",
            "an unreadable last line counts the socket, never an earlier line"
        ); // WHAT: the socket's address. WHY: review info: filter_map fell back to the earlier line
    }

    #[test]
    fn a_version_root_rolled_back_from_is_not_fetched_again() {
        let n: u64 = rand::random(); // WHAT: a fresh folder name. WHY: tests run side by side
        let state = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-scratch")
            .join(format!("hyperview-cloud-floor-{n:016x}")); // WHAT: root's folder, for the test. WHY: removed below
        std::fs::create_dir_all(&state).unwrap();
        assert!(
            above_roots_floor(&state, "0.8.5"),
            "no floor, anything goes"
        ); // WHAT: nothing rolled back. WHY: the ordinary case
        std::fs::write(state.join("refused"), "0.8.5\n").unwrap(); // WHAT: root rolled back from 0.8.5. WHY: below
        assert!(
            !above_roots_floor(&state, "0.8.5"),
            "the version rolled back from is not fetched again"
        ); // WHAT: refused. WHY: root would refuse it
        assert!(!above_roots_floor(&state, "0.8.4"), "nor an older one");
        assert!(above_roots_floor(&state, "0.8.6"), "a newer one is"); // WHAT: allowed. WHY: the way forward
        let _ = std::fs::remove_dir_all(&state); // WHAT: tidied. WHY: tests leave nothing
    }

    #[test]
    fn only_https_through_the_front_counts_as_encrypted() {
        assert!(came_in_encrypted(&headers(&[
            ("x-forwarded-proto", "https"),
            ("x-forwarded-for", "203.0.113.9")
        ]))); // WHAT: what Caddy sends. WHY: the one way in
        assert!(!came_in_encrypted(&headers(&[
            ("x-forwarded-proto", "http"),
            ("x-forwarded-for", "203.0.113.9")
        ]))); // WHAT: plain HTTP through the front. WHY: refused
        assert!(!came_in_encrypted(&headers(&[(
            "x-forwarded-proto",
            "https"
        )]))); // WHAT: no front entry. WHY: not passed on by the front
        assert!(!came_in_encrypted(&headers(&[(
            "x-forwarded-for",
            "203.0.113.9"
        )]))); // WHAT: no scheme. WHY: not known to be HTTPS
        assert!(!came_in_encrypted(&headers(&[
            ("x-forwarded-proto", "https, http"),
            ("x-forwarded-for", "203.0.113.9")
        ]))); // WHAT: the last word is http. WHY: the nearest proxy's word counts
    }

    #[test]
    fn a_staged_update_is_whole_signed_and_alone() {
        let n: u64 = rand::random(); // WHAT: a fresh folder name. WHY: tests run side by side
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-scratch")
            .join(format!("hyperview-cloud-staged-{n:016x}")); // WHAT: a scratch folder. WHY: removed below
        let (data, state) = (base.join("data"), base.join("state")); // WHAT: the data folder and root's. WHY: as on the machine
        std::fs::create_dir_all(&state).unwrap();
        let program = b"the new server".to_vec(); // WHAT: the program's bytes. WHY: staged as they are
        let release = hub::update::Release {
            version: "9.9.9".into(),
            channel: hub::update::Channel::Stable,
            platform: hub::feed::SERVER_PLATFORM.into(),
            published: "2026-12-09".into(),
            notes: String::new(),
            download: "ExcaliburView-Server-linux".into(),
            bytes: program.len() as u64,
            digest: hub::update::hex(&<sha2::Sha256 as sha2::Digest>::digest(&program)),
            signature: "ab".repeat(64),
            key: "test".into(),
            minimum_api_version: 1,
        }; // WHAT: a release with a well-formed signature. WHY: the caller has checked it; here only its shape matters
        stage_for_root(&data, &state, &release, &program).expect("staged"); // WHAT: staged. WHY: the subject
        let staged = data.join(STAGE); // WHAT: where it went. WHY: read back
        assert_eq!(std::fs::read(staged.join("program")).unwrap(), program); // WHAT: the program, whole. WHY: root checks it
        assert_eq!(
            std::fs::read(staged.join("release.msg")).unwrap(),
            release.signing_payload()
        ); // WHAT: exactly what was signed. WHY: root verifies over it
        assert_eq!(
            std::fs::read_to_string(staged.join("release.sig"))
                .unwrap()
                .len(),
            88
        ); // WHAT: 64 bytes, base64. WHY: what openssl checks
        assert_eq!(
            std::fs::read_to_string(staged.join("apply.request")).unwrap(),
            "9.9.9"
        ); // WHAT: the request, last. WHY: root starts on it
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _; // WHAT: the mode. WHY: checked below
            assert_eq!(
                std::fs::metadata(staged.join("program"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            ); // WHAT: private. WHY: nobody else swaps it
        }
        let again = stage_for_root(&data, &state, &release, &program); // WHAT: a second while the first waits. WHY: one at a time
        assert!(
            again.is_err(),
            "a second update never replaces one root hasn't taken"
        );
        assert!(report_from(&data, &state, std::time::SystemTime::now()).waiting); // WHAT: shown as waiting. WHY: Fleet sees it
        std::fs::remove_file(staged.join("apply.request")).unwrap(); // WHAT: root took it. WHY: the next may be staged
        std::fs::write(state.join("busy"), "now").unwrap(); // WHAT: root busy. WHY: below
        assert!(
            stage_for_root(&data, &state, &release, &program).is_err(),
            "nothing is staged while root is busy"
        ); // WHAT: refused. WHY: one at a time
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(16 * 60); // WHAT: sixteen minutes on. WHY: a busy marker that old is from a killed run
        assert!(
            !root_is_busy(&state, later),
            "an old busy marker doesn't count"
        );
        let mut bad = release.clone(); // WHAT: a signature that isn't 64 bytes. WHY: refused before root is asked
        bad.signature = "ab".into();
        std::fs::remove_file(state.join("busy")).unwrap();
        assert!(stage_for_root(&data, &state, &bad, &program).is_err());
        let _ = std::fs::remove_dir_all(&base); // WHAT: tidied. WHY: tests leave nothing
    }

    #[test]
    fn the_report_believes_only_a_recent_plain_word_from_root() {
        let n: u64 = rand::random(); // WHAT: a fresh folder name. WHY: tests run side by side
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-scratch")
            .join(format!("hyperview-cloud-report-{n:016x}")); // WHAT: a scratch folder. WHY: removed below
        let (data, state) = (base.join("data"), base.join("state")); // WHAT: the two folders. WHY: as on the machine
        std::fs::create_dir_all(&state).unwrap();
        let now = std::time::SystemTime::now(); // WHAT: now. WHY: freshness is judged against it
        assert_eq!(
            report_from(&data, &state, now),
            UpdateReport {
                waiting: false,
                busy: false,
                last: None,
                watcher: "unknown".into()
            }
        ); // WHAT: nothing yet. WHY: unknown, never a guess
        std::fs::write(
            state.join("watch.json"),
            r#"{"at":"x","state":"active","found":"active"}"#,
        )
        .unwrap(); // WHAT: root's look. WHY: below
        std::fs::write(
            state.join("last.json"),
            r#"{"action":"update","version":"9.9.9","ok":true}"#,
        )
        .unwrap(); // WHAT: root's outcome. WHY: below
        let read = report_from(&data, &state, now); // WHAT: read now. WHY: fresh
        assert_eq!(read.watcher, "active");
        assert_eq!(
            read.last
                .as_ref()
                .and_then(|l| l.get("version"))
                .and_then(serde_json::Value::as_str),
            Some("9.9.9")
        );
        let later = now + std::time::Duration::from_secs(16 * 60); // WHAT: sixteen minutes on. WHY: the watch report is stale then
        assert_eq!(
            report_from(&data, &state, later).watcher,
            "unknown",
            "an old look says nothing about now"
        );
        std::fs::write(state.join("watch.json"), r#"{"state":"<b>active</b>"}"#).unwrap(); // WHAT: not a plain word. WHY: never shown
        assert_eq!(report_from(&data, &state, now).watcher, "unknown");
        let _ = std::fs::remove_dir_all(&base); // WHAT: tidied. WHY: tests leave nothing
    }
}
