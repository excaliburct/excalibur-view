//! The Office Server in Excalibur's cloud (docs/CLOUD-HOSTING.md), proven
//! end to end: a real server started in cloud mode on this machine, reached
//! the way the web front (Caddy) reaches it, with `X-Forwarded-For` naming a
//! public-style caller and `X-Forwarded-Proto` saying how the caller came in.

use std::sync::Arc; // WHAT: shared signers. WHY: one computer's key used across requests

use hub::device::{Ask, DeviceKey, Signer}; // WHAT: a computer's key and what it sends. WHY: every request to the Office Server is signed
use hyperview_server::{Config, Store}; // WHAT: the settings and the database. WHY: a cloud server started from them, its store read beside it
use serde_json::{json, Value}; // WHAT: JSON. WHY: bodies and answers

const PASSWORD: &str = "brace-gusset-purlin-shim-42"; // WHAT: a password long enough. WHY: everybody's here

/// A cloud server, running.
struct Cloud {
    data: std::path::PathBuf, // WHAT: its data folder. WHY: its store is read and set beside it
    port: u16, // WHAT: where it listens on this machine. WHY: the "front" calls it there
    _runtime: tokio::runtime::Runtime, // WHAT: its runtime. WHY: dropped, it stops
}

impl Drop for Cloud {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data); // WHAT: its folder removed. WHY: tests leave nothing
    }
}

/// What came back.
struct Answer {
    status: u16,            // WHAT: the status. WHY: checked
    body: Value,            // WHAT: the JSON, or null. WHY: checked
    strict: Option<String>, // WHAT: its Strict-Transport-Security header. WHY: every cloud answer carries one
}

/// One request the way the front sends it: `from` is the caller's own
/// address as the front adds it (or no front at all when `None`), `proto`
/// what the front says the caller used.
struct Call<'a> {
    method: &'a str,                 // WHAT: GET, POST... WHY: the request line
    path: &'a str,                   // WHAT: the path and query. WHY: likewise, and signed
    from: Option<&'a str>, // WHAT: X-Forwarded-For, or no front. WHY: who the caller is counted as
    proto: &'a str,        // WHAT: X-Forwarded-Proto. WHY: https unless a test says otherwise
    token: Option<&'a str>, // WHAT: a session. WHY: who is signed in
    device: Option<&'a Signer>, // WHAT: the computer that signs. WHY: §4
    body: Option<Value>,   // WHAT: a JSON body. WHY: posted
    extra: &'a [(&'a str, &'a str)], // WHAT: headers a caller adds itself. WHY: what a guesser sends
    maintenance: Option<&'a str>,    // WHAT: Fleet's key. WHY: the maintenance channel
}

impl<'a> Call<'a> {
    fn new(method: &'a str, path: &'a str) -> Call<'a> {
        Call {
            method,
            path,
            from: Some("203.0.113.7"),
            proto: "https",
            token: None,
            device: None,
            body: None,
            extra: &[],
            maintenance: None,
        } // WHAT: a caller on the internet, through the front, over HTTPS. WHY: the ordinary case
    }
}

fn start(set_up: impl FnOnce(&Store)) -> Cloud {
    start_with(set_up, |_| {})
}

fn start_with(set_up: impl FnOnce(&Store), adjust: impl FnOnce(&mut Config)) -> Cloud {
    let n: u64 = rand::random(); // WHAT: a fresh folder name. WHY: tests run side by side
    let data = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("in-the-cloud-{n:016x}")); // WHAT: under the build's own scratch. WHY: never shared
    let mut config = Config {
        name: "Acme Steel".into(),
        data: data.clone(),
        listen: "127.0.0.1:0".parse().unwrap(),
        tls: false,
        devices: hyperview_server::config::Devices::Required,
        cloud: Ok(true),
        ..Config::default()
    }; // WHAT: a server as the cloud runs it: this machine only, no HTTPS of its own, devices required. WHY: the shipped settings (deploy/cloud/setup.sh)
    adjust(&mut config); // WHAT: a test's own change. WHY: the maintenance key, say
    std::fs::create_dir_all(&data).unwrap();
    let store = Store::open(&config.database(), &config.blobs()).unwrap(); // WHAT: the database. WHY: a test may put things in before the start
    set_up(&store);
    drop(store);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap(); // WHAT: the server's runtime. WHY: requests below block
    let (told, heard) = std::sync::mpsc::channel(); // WHAT: the port, once it listens. WHY: calls go there
    runtime.spawn(async move {
        let _ = hyperview_server::run::serve(config, std::future::pending(), move |serving| {
            let _ = told.send(serving.address.port());
        })
        .await; // WHAT: served until the runtime goes. WHY: the test's life
    });
    let port = heard
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the cloud server started"); // WHAT: its port. WHY: below
    Cloud {
        data,
        port,
        _runtime: runtime,
    }
}

impl Cloud {
    fn store(&self) -> Store {
        let config = Config {
            data: self.data.clone(),
            ..Config::default()
        }; // WHAT: the same folder. WHY: the same database
        Store::open(&config.database(), &config.blobs()).unwrap()
    }

    fn call(&self, call: &Call<'_>) -> Answer {
        let body = call
            .body
            .as_ref()
            .map(|b| serde_json::to_vec(b).unwrap())
            .unwrap_or_default(); // WHAT: the body's bytes. WHY: signed as sent
        let mut request = ureq::request(
            call.method,
            &format!("http://127.0.0.1:{}{}", self.port, call.path),
        ); // WHAT: to the server on this machine. WHY: as the front sends it
        if let Some(from) = call.from {
            request = request
                .set("X-Forwarded-For", from)
                .set("X-Forwarded-Proto", call.proto); // WHAT: what the front adds. WHY: the caller's address and how it came in
        }
        if let Some(token) = call.token {
            request = request.set("Authorization", &format!("Bearer {token}"));
        }
        if let Some(key) = call.maintenance {
            request = request.set("x-av-update-key", key); // WHAT: Fleet's key. WHY: the maintenance channel
        }
        for (name, value) in call.extra {
            request = request.set(name, value); // WHAT: a header the caller sent. WHY: the front passes these through
        }
        if let Some(device) = call.device {
            let signed = device
                .sign(
                    hub::device::NO_PIN,
                    call.method,
                    call.path,
                    &body,
                    hub::device::unix_now(),
                )
                .unwrap(); // WHAT: signed for a server with no certificate of its own. WHY: in the cloud the front's certificate is the one the caller sees
            request = request
                .set(hub::device::HEADER_DEVICE, &signed.device)
                .set(hub::device::HEADER_TIME, &signed.time)
                .set(hub::device::HEADER_SIGNATURE, &signed.signature)
                .set(hub::device::HEADER_BODY, &signed.body); // WHAT: the four headers. WHY: §4
        }
        let sent = if call.body.is_some() {
            request
                .set("Content-Type", "application/json")
                .send_bytes(&body)
        } else {
            request.call()
        }; // WHAT: sent. WHY: below
        let response = match sent {
            Ok(r) | Err(ureq::Error::Status(_, r)) => r,
            Err(e) => panic!("{} {}: nothing answered: {e}", call.method, call.path),
        };
        let strict = response
            .header("strict-transport-security")
            .map(str::to_string); // WHAT: the mark. WHY: checked
        let status = response.status(); // WHAT: the status. WHY: checked
        Answer {
            status,
            body: response.into_json().unwrap_or(Value::Null),
            strict,
        }
    }
}

fn computer(seed: u8) -> Arc<Signer> {
    Arc::new(Signer::new(DeviceKey::from_secret(&[seed; 32]))) // WHAT: one computer's key. WHY: one per PC
}

fn ask(key: &Signer, name: &str) -> Value {
    let ask = Ask::signed(
        key.key(),
        hub::device::NO_PIN,
        "view",
        "0.8.4",
        "LAPTOP",
        name,
        name,
        "windows-x64",
        hub::device::unix_now(),
    )
    .unwrap(); // WHAT: this computer's request, signed for this server. WHY: carried by a join from outside (§5)
    serde_json::to_value(ask).unwrap()
}

fn join(code: &str, name: &str, email: &str, password: &str, key: &Signer) -> Value {
    json!({"code": code, "name": name, "email": email, "password": password, "device": ask(key, name)})
    // WHAT: a join, carrying the computer. WHY: how a computer outside gets in
}

/// The first administrator in, by the invitation made on the server: their
/// session and their computer.
fn first_admin(cloud: &Cloud) -> (String, Arc<Signer>) {
    let (code, _) =
        hyperview_server::api::invite_admin_here(&cloud.store(), "sam@acme.test", None).unwrap(); // WHAT: made at the server's console. WHY: the only way an administrator's invitation is made
    let sams = computer(1); // WHAT: Sam's computer. WHY: below
    let joined = cloud.call(&Call {
        body: Some(join(&code, "Sam", "sam@acme.test", PASSWORD, &sams)),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: Sam joins from the internet. WHY: the subject
    assert_eq!(joined.status, 200, "{}", joined.body);
    assert_eq!(
        joined.body["user"]["role"], "admin",
        "the invitation made Sam the administrator"
    ); // WHAT: an administrator. WHY: as invited
    (joined.body["token"].as_str().unwrap().to_string(), sams)
}

/// An invitation made by the administrator through the API: its code.
fn invite(cloud: &Cloud, token: &str, admin: &Signer, email: &str, role: &str) -> String {
    let made = cloud.call(&Call {
        token: Some(token),
        device: Some(admin),
        body: Some(json!({"email": email, "name": "", "role": role})),
        ..Call::new("POST", "/api/v1/admin/invites")
    }); // WHAT: one invitation. WHY: below
    assert_eq!(made.status, 200, "{}", made.body);
    made.body["code"].as_str().unwrap().to_string()
}

fn audit_lines(cloud: &Cloud) -> Vec<(String, String, String, String)> {
    cloud
        .store()
        .with(|db| {
            let mut statement =
                db.prepare("SELECT action, email, subject, detail FROM audit ORDER BY rowid")?;
            let rows = statement.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                ))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap() // WHAT: every audit line. WHY: admin actions on joining and invitations are checked there
}

#[test]
fn a_request_that_did_not_come_through_the_front_over_https_is_refused_unread() {
    let cloud = start(|_| {}); // WHAT: a fresh cloud server. WHY: the door is checked on its own
    let direct = cloud.call(&Call {
        from: None,
        ..Call::new("GET", "/api/v1/health")
    }); // WHAT: straight to the server, no front. WHY: something on the machine, or a front set up wrong
    assert_eq!(direct.status, 426, "no front, refused"); // WHAT: 426. WHY: only the front passes requests on
    assert_eq!(direct.body["error"], "https_only");
    let plain = cloud.call(&Call {
        proto: "http",
        ..Call::new("GET", "/api/v1/health")
    }); // WHAT: through the front, over plain HTTP. WHY: a front that passed port 80 on
    assert_eq!(plain.status, 426, "plain HTTP through the front, refused");
    let fleet = cloud.call(&Call {
        from: None,
        ..Call::new("GET", "/api/version")
    }); // WHAT: the maintenance channel's open route, no front. WHY: every route is behind the same door
    assert_eq!(fleet.status, 426);
    let encrypted = cloud.call(&Call::new("GET", "/api/v1/health")); // WHAT: through the front over HTTPS. WHY: the one way in
    assert_eq!(encrypted.status, 200, "{}", encrypted.body);
    assert_eq!(
        encrypted.strict.as_deref(),
        Some("max-age=31536000"),
        "every answer says HTTPS only, for a year"
    ); // WHAT: HSTS. WHY: a browser never tries plain HTTP here again
    assert_eq!(
        encrypted.body["claimed"], true,
        "a cloud server is never offered for claiming"
    ); // WHAT: claimed. WHY: set up by Excalibur, never claimed over the internet
}

#[test]
fn nobody_claims_a_cloud_server_or_asks_in_without_a_code() {
    let cloud = start(|_| {}); // WHAT: a fresh, empty cloud server. WHY: on an office's own server, the first computer to ask would be its admin
    let dana = computer(9); // WHAT: a stranger's computer. WHY: below
    let asked = cloud.call(&Call {
        body: Some(ask(&dana, "Dana")),
        ..Call::new("POST", "/api/v1/devices/request")
    }); // WHAT: a computer asking to be let in. WHY: in the office, the first one claims the server
    assert_eq!(asked.status, 403, "{}", asked.body); // WHAT: refused. WHY: the cloud has no office network
    assert_eq!(asked.body["error"], "not_on_the_office_network");
    let claimed = cloud.call(&Call { device: Some(&dana), body: Some(json!({"company": "Mine", "name": "Dana", "email": "dana@x.test", "password": PASSWORD})), ..Call::new("POST", "/api/v1/setup") }); // WHAT: a claim. WHY: the same
    assert!(
        claimed.status >= 400,
        "nobody claims a cloud server: {} {}",
        claimed.status,
        claimed.body
    );
    assert_eq!(cloud.store().is_empty().unwrap(), true, "nothing was made");
}

#[test]
fn a_cloud_server_refuses_to_be_claimed_even_where_no_device_is_asked_for() {
    let cloud = start_with(
        |_| {},
        |config| config.devices = hyperview_server::config::Devices::NotRequired,
    ); // WHAT: the device list's gate off. WHY: the claim's own refusal is proven, not the gate's in front of it
    let claimed = cloud.call(&Call { body: Some(json!({"company": "Mine", "name": "Dana", "email": "dana@x.test", "password": PASSWORD})), ..Call::new("POST", "/api/v1/setup") }); // WHAT: a stranger claiming the empty server. WHY: on an office's own server the first comer may
    assert_eq!(claimed.status, 403, "{}", claimed.body); // WHAT: refused. WHY: a cloud server is set up by Excalibur
    assert_eq!(claimed.body["error"], "set_up_by_excalibur");
    assert!(cloud.store().is_empty().unwrap(), "nothing was made");
}

#[test]
fn the_first_administrator_and_everybody_after_come_in_by_invitation() {
    let cloud = start(|_| {}); // WHAT: a fresh cloud server. WHY: as Excalibur makes one for a company
    let (sam, sams) = first_admin(&cloud); // WHAT: the administrator, by the console's invitation. WHY: the cloud's first account
    let me = cloud.call(&Call {
        device: Some(&sams),
        ..Call::new("GET", "/api/v1/devices/me")
    }); // WHAT: how Sam's computer stands. WHY: it should be the admin computer
    assert_eq!(
        (me.body["state"].as_str(), me.body["admin"].as_bool()),
        (Some("approved"), Some(true)),
        "{}",
        me.body
    ); // WHAT: approved, an admin. WHY: it approves the office's computers
    let code = invite(&cloud, &sam, &sams, "dana@acme.test", "estimator"); // WHAT: Dana's invitation. WHY: per person, from the administrator
    let listed = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        ..Call::new("GET", "/api/v1/admin/invites")
    }); // WHAT: the list. WHY: listed until used
    assert_eq!(listed.body.as_array().map(Vec::len), Some(1));
    assert_eq!(listed.body[0]["email"], "dana@acme.test");
    assert_eq!(listed.body[0]["run_out"], false);
    let danas = computer(2); // WHAT: Dana's computer. WHY: below
    let someone_else = cloud.call(&Call {
        from: Some("203.0.113.40"),
        body: Some(join(
            &code,
            "Mallory",
            "mallory@evil.test",
            PASSWORD,
            &computer(3),
        )),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: a forwarded invitation, used by somebody else. WHY: named invitations are for their person
    assert_eq!(someone_else.status, 400, "{}", someone_else.body);
    let joined = cloud.call(&Call {
        body: Some(join(&code, "Dana", "dana@acme.test", PASSWORD, &danas)),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: Dana joins with it. WHY: the subject
    assert_eq!(joined.status, 200, "{}", joined.body);
    assert_eq!(joined.body["user"]["role"], "estimator", "as invited");
    let token = joined.body["token"].as_str().unwrap().to_string(); // WHAT: Dana's session. WHY: below
    let me = cloud.call(&Call {
        token: Some(&token),
        device: Some(&danas),
        ..Call::new("GET", "/api/v1/me")
    }); // WHAT: Dana, on her approved computer. WHY: the join let it in
    assert_eq!(me.status, 200, "{}", me.body);
    let again = cloud.call(&Call {
        from: Some("203.0.113.41"),
        body: Some(join(
            &code,
            "Dana",
            "dana@acme.test",
            PASSWORD,
            &computer(4),
        )),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: the same invitation a second time. WHY: single use
    assert_eq!(again.status, 403, "{}", again.body);
    let listed = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        ..Call::new("GET", "/api/v1/admin/invites")
    }); // WHAT: the list after. WHY: a used invitation leaves it
    assert_eq!(
        listed.body.as_array().map(Vec::len),
        Some(0),
        "{}",
        listed.body
    );
    let lines = audit_lines(&cloud); // WHAT: the log. WHY: every invitation made and used is in it
    assert!(
        lines
            .iter()
            .any(|(a, who, about, said)| a == "invitation_made"
                && who == "the server console"
                && about == "sam@acme.test"
                && said.contains("as admin")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|(a, who, about, _)| a == "invitation_made"
            && who == "sam@acme.test"
            && about == "dana@acme.test"),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .filter(|(a, _, _, _)| a == "invitation_used")
            .count()
            >= 2,
        "{lines:?}"
    );
}

#[test]
fn an_invitation_lets_a_new_computer_in_for_somebody_who_already_has_an_account() {
    let cloud = start(|_| {}); // WHAT: a cloud server. WHY: a computer can't ask from an office network there
    let (sam, sams) = first_admin(&cloud); // WHAT: the administrator. WHY: makes the invitations
    let first = invite(&cloud, &sam, &sams, "dana@acme.test", "viewer"); // WHAT: Dana's first invitation, as a viewer. WHY: her account
    let joined = cloud.call(&Call {
        body: Some(join(
            &first,
            "Dana",
            "dana@acme.test",
            PASSWORD,
            &computer(2),
        )),
        ..Call::new("POST", "/api/v1/join")
    });
    assert_eq!(joined.status, 200, "{}", joined.body);
    let second = invite(&cloud, &sam, &sams, "dana@acme.test", "estimator"); // WHAT: an invitation for her new laptop, saying estimator. WHY: an invitation never changes an account's role
    let laptop = computer(5); // WHAT: the new laptop. WHY: below
    let wrong = cloud.call(&Call {
        from: Some("203.0.113.50"),
        body: Some(join(
            &second,
            "Dana",
            "dana@acme.test",
            "not-her-password-at-all",
            &laptop,
        )),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: the invitation without her password. WHY: a forwarded invitation is no way in to her account
    assert_eq!(wrong.status, 401, "{}", wrong.body);
    let right = cloud.call(&Call {
        from: Some("203.0.113.50"),
        body: Some(join(
            &second,
            "Somebody",
            "dana@acme.test",
            PASSWORD,
            &laptop,
        )),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: with her password. WHY: the invitation was kept for her
    assert_eq!(right.status, 200, "{}", right.body);
    assert_eq!(
        right.body["user"]["role"], "viewer",
        "the account keeps its own role"
    ); // WHAT: viewer still. WHY: never the invitation's
    assert_eq!(right.body["user"]["name"], "Dana", "and its own name");
    let me = cloud.call(&Call {
        device: Some(&laptop),
        ..Call::new("GET", "/api/v1/devices/me")
    }); // WHAT: the laptop. WHY: let in
    assert_eq!(
        (me.body["state"].as_str(), me.body["admin"].as_bool()),
        (Some("approved"), Some(false)),
        "{}",
        me.body
    ); // WHAT: approved, not an admin. WHY: an invitation never makes an admin computer for an account
    let again = cloud.call(&Call {
        from: Some("203.0.113.51"),
        body: Some(join(
            &second,
            "Dana",
            "dana@acme.test",
            PASSWORD,
            &computer(6),
        )),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: the invitation again. WHY: single use
    assert_eq!(again.status, 403, "{}", again.body);
    let lines = audit_lines(&cloud); // WHAT: the log. WHY: the new computer is written
    assert!(
        lines.iter().any(|(a, who, _, said)| a == "invitation_used"
            && who == "dana@acme.test"
            && said.contains("new computer")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|(a, _, _, said)| a == "sign-in refused" && said.contains("did not match")),
        "{lines:?}"
    );
}

#[test]
fn guessing_is_counted_by_the_callers_own_address_through_the_front() {
    let cloud = start(|store| {
        store.set_setting("joining", "closed").unwrap(); // WHAT: no code; only invitations. WHY: any code typed is a guess at one
    });
    let guess = |n: u32, from: &str, extra: &[(&str, &str)]| {
        cloud.call(&Call { from: Some(from), extra, body: Some(json!({"code": format!("beam-beam-beam-beam-beam-{n:04x}"), "name": "G", "email": format!("g{n}@x.test"), "password": PASSWORD})), ..Call::new("POST", "/api/v1/join") }).status
    }; // WHAT: one guess at an invitation. WHY: below
    let first: Vec<u16> = (0..3).map(|n| guess(n, "203.0.113.7", &[])).collect(); // WHAT: three guesses from one caller. WHY: free
    assert_eq!(first, vec![403, 403, 403]);
    let rotating: Vec<u16> = (3..7)
        .map(|n| {
            let claimed = format!("198.51.100.{n}"); // WHAT: a new address claimed each time. WHY: what a guesser sends to be somebody new
            guess(
                n,
                &format!("{claimed}, 203.0.113.7"),
                &[("CF-Connecting-IP", &claimed), ("X-Real-IP", &claimed)],
            ) // WHAT: the claims, then the front's own entry. WHY: the front passes those headers through as written
        })
        .collect();
    assert!(
        rotating.iter().all(|s| *s == 429),
        "made-up addresses got the guesser more tries: {rotating:?}"
    ); // WHAT: held. WHY: only the front's own entry counts
    assert_eq!(
        guess(8, "203.0.113.8", &[]),
        403,
        "another caller is not held up by the first"
    ); // WHAT: a second address, its own count. WHY: per caller, as the front sees them
}

#[test]
fn signing_in_is_limited_by_the_callers_address_through_the_front() {
    let cloud = start(|_| {});
    let (_, sams) = first_admin(&cloud); // WHAT: an approved computer. WHY: in the cloud only an approved computer reaches the sign-in at all
    let sign_in = |email: &str, password: &str, from: &str| {
        cloud
            .call(&Call {
                from: Some(from),
                device: Some(&sams),
                body: Some(json!({"email": email, "password": password})),
                ..Call::new("POST", "/api/v1/auth/token")
            })
            .status
    }; // WHAT: one sign-in. WHY: below
    let wrong: Vec<u16> = (0..7)
        .map(|_| sign_in("nobody@acme.test", "wrong-password-guess", "203.0.113.20"))
        .collect(); // WHAT: guesses from one caller. WHY: five free, then a wait
    assert_eq!(&wrong[..5], &[401, 401, 401, 401, 401], "{wrong:?}");
    assert!(wrong[5..].iter().all(|s| *s == 429), "{wrong:?}");
    assert_eq!(
        sign_in("sam@acme.test", PASSWORD, "203.0.113.20"),
        429,
        "the guessing caller waits even with a right password"
    ); // WHAT: held. WHY: the address owes its wait
    assert_eq!(
        sign_in("sam@acme.test", PASSWORD, "203.0.113.21"),
        200,
        "another caller is not held up"
    ); // WHAT: let in. WHY: per caller
}

#[test]
fn a_join_code_in_the_cloud_always_runs_out_and_every_change_is_written_down() {
    let cloud = start(|_| {});
    let (sam, sams) = first_admin(&cloud);
    let change = |body: Value| {
        cloud.call(&Call {
            token: Some(&sam),
            device: Some(&sams),
            body: Some(body),
            ..Call::new("POST", "/api/v1/admin/joining")
        })
    }; // WHAT: one change. WHY: below
    assert_eq!(
        change(json!({"how": "code", "days": 0})).status,
        400,
        "a code that never runs out is refused in the cloud"
    );
    assert_eq!(
        change(json!({"how": "code", "days": 91})).status,
        400,
        "ninety days at most"
    );
    assert_eq!(
        change(json!({"how": "open"})).status,
        400,
        "open joining is refused in the cloud"
    );
    let made = change(json!({"how": "code"})); // WHAT: a code, nothing else said. WHY: a week
    assert_eq!(made.status, 200, "{}", made.body);
    let code = made.body["code"].as_str().unwrap().to_string(); // WHAT: the code. WHY: below
    let until = made.body["until"].as_str().unwrap().to_string(); // WHAT: when it runs out. WHY: about a week from now
    let week = time::OffsetDateTime::now_utc() + time::Duration::days(7); // WHAT: a week from now. WHY: compared by day
    assert_eq!(
        &until[..10],
        &week
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap()[..10],
        "a week unless said"
    );
    cloud
        .store()
        .set_setting("join_until", "2000-01-01T00:00:00Z")
        .unwrap(); // WHAT: its date gone by. WHY: below
    let read = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        ..Call::new("GET", "/api/v1/admin/joining")
    }); // WHAT: as the Office panel reads it. WHY: the administrator is told plainly
    assert_eq!(read.body["run_out"], true, "{}", read.body);
    let late = cloud.call(&Call {
        from: Some("203.0.113.60"),
        body: Some(join(
            &code,
            "Dana",
            "dana@acme.test",
            PASSWORD,
            &computer(2),
        )),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: the old code, after its date. WHY: refused
    assert_eq!(late.status, 403, "{}", late.body);
    let fresh = change(json!({"new_code": true, "days": 30})); // WHAT: a new code for a month. WHY: the old one is dead
    assert_eq!(fresh.body["run_out"], false);
    let joined = cloud.call(&Call {
        from: Some("203.0.113.61"),
        body: Some(join(
            fresh.body["code"].as_str().unwrap(),
            "Dana",
            "dana@acme.test",
            PASSWORD,
            &computer(2),
        )),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: the new code. WHY: works
    assert_eq!(joined.status, 200, "{}", joined.body);
    let lines = audit_lines(&cloud); // WHAT: the log. WHY: every change to joining is in it
    let changes: Vec<&(String, String, String, String)> = lines
        .iter()
        .filter(|(a, _, _, _)| a == "changed how people join")
        .collect(); // WHAT: the joining changes. WHY: two went through
    assert_eq!(changes.len(), 2, "{lines:?}");
    assert!(
        changes
            .iter()
            .all(|(_, who, _, said)| who == "sam@acme.test" && !said.contains(&code)),
        "the code itself is never written: {changes:?}"
    ); // WHAT: who, never the code. WHY: an audit line is kept for good
    assert!(
        changes[0].3.contains("joining closed to code"),
        "{changes:?}"
    );
}

#[test]
fn a_cloud_server_started_with_a_code_that_never_runs_out_gives_it_a_week() {
    let cloud = start(|store| {
        store.set_setting("joining", "code").unwrap(); // WHAT: a code. WHY: as an office's own server keeps one
        store
            .set_setting("join_code", "beam-brace-camber-deck-flange-1a2b")
            .unwrap(); // WHAT: the code. WHY: moved in with an office's data
    }); // WHAT: started in the cloud. WHY: the start fixes it
    let until = cloud
        .store()
        .setting("join_until")
        .unwrap()
        .unwrap_or_default(); // WHAT: its date now. WHY: a week
    assert!(
        !until.is_empty(),
        "a code that never ran out was given a date"
    );
    let lines = audit_lines(&cloud);
    assert!(
        lines
            .iter()
            .any(|(a, who, _, said)| a == "changed how people join"
                && who == "the server"
                && said.contains("7 days")),
        "{lines:?}"
    );
    let open = start(|store| store.set_setting("joining", "open").unwrap()); // WHAT: open joining moved in. WHY: closed at the start
    assert_eq!(
        open.store().setting("joining").unwrap().as_deref(),
        Some("closed")
    );
}

#[test]
fn invitations_last_a_week_a_month_at_most_and_are_bounded() {
    let cloud = start(|_| {});
    let (sam, sams) = first_admin(&cloud);
    let make = |days: Option<u32>| {
        cloud.call(&Call {
            token: Some(&sam),
            device: Some(&sams),
            body: Some(json!({"email": "x@acme.test", "role": "viewer", "days": days})),
            ..Call::new("POST", "/api/v1/admin/invites")
        })
    }; // WHAT: one invitation. WHY: below
    let week = make(None); // WHAT: no life said. WHY: a week
    let expected = (time::OffsetDateTime::now_utc() + time::Duration::days(7))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap(); // WHAT: a week from now. WHY: compared by day
    assert_eq!(
        &week.body["expires"].as_str().unwrap()[..10],
        &expected[..10]
    );
    assert_eq!(make(Some(31)).status, 400, "a month at most");
    let admin = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        body: Some(json!({"email": "boss@acme.test", "role": "admin"})),
        ..Call::new("POST", "/api/v1/admin/invites")
    }); // WHAT: an administrator's invitation through the API. WHY: only the console makes one
    assert_eq!(admin.status, 400, "{}", admin.body);
    cloud
        .store()
        .with(|db| {
            for n in 0..199 {
                db.execute("INSERT INTO invites (code, email, name, role, made, made_by, expires) VALUES (?1, 'y@acme.test', '', 'viewer', '2026-12-09T00:00:00Z', 'usr', '2999-01-01T00:00:00Z')", [format!("code-{n}")])?;
            }
            Ok(())
        })
        .unwrap(); // WHAT: 199 more waiting, 200 in all. WHY: the bound
    assert_eq!(make(None).status, 409, "the list is bounded");
    let missing = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        ..Call::new("DELETE", "/api/v1/admin/invites/no-such-code")
    }); // WHAT: throwing away nothing. WHY: 404, and no line saying one went
    assert_eq!(missing.status, 404, "{}", missing.body);
    let gone = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        ..Call::new(
            "DELETE",
            &format!(
                "/api/v1/admin/invites/{}",
                week.body["code"].as_str().unwrap()
            ),
        )
    }); // WHAT: the first one thrown away. WHY: sent to the wrong person, say
    assert_eq!(gone.status, 200, "{}", gone.body);
    let lines = audit_lines(&cloud);
    assert_eq!(
        lines
            .iter()
            .filter(|(a, _, _, _)| a == "invitation_dropped")
            .count(),
        1,
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|(a, who, about, _)| a == "invitation_dropped"
                && who == "sam@acme.test"
                && about == "x@acme.test"),
        "{lines:?}"
    );
}

#[test]
fn a_cloud_server_never_turns_on_a_tunnel() {
    let cloud = start(|_| {});
    let (sam, sams) = first_admin(&cloud);
    let asked = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        body: Some(json!({"token": "x".repeat(120), "hostname": "drawings.acme.test"})),
        ..Call::new("POST", "/api/v1/admin/remote")
    }); // WHAT: remote access turned on. WHY: refused in the cloud
    assert_eq!(asked.status, 400, "{}", asked.body);
}

#[test]
fn the_maintenance_channel_takes_only_the_key_whose_fingerprint_it_holds_and_counts_guesses_by_caller(
) {
    let key = "Cloud-maintenance-key-0123456789abcdef"; // WHAT: Fleet's key. WHY: only its fingerprint is on the server
    let cloud = start_with(
        |_| {},
        |config| config.maintenance_key_sha256 = Some(hyperview_server::fleet::key_digest(key)),
    ); // WHAT: given the fingerprint, as the secrets tool sets it. WHY: the shipped way
    let ops = |from: &str, given: &str| {
        cloud.call(&Call {
            from: Some(from),
            maintenance: Some(given),
            ..Call::new("GET", "/api/admin/ops")
        })
    }; // WHAT: Fleet's health question. WHY: below
    let right = ops("203.0.113.90", key); // WHAT: Fleet, with its key. WHY: let in
    assert_eq!(right.status, 200, "{}", right.body);
    assert!(
        right.body.get("update").is_some(),
        "a cloud server tells Fleet how its own update stands: {}",
        right.body
    ); // WHAT: root's side shown. WHY: a stuck update is seen
    for _ in 0..5 {
        assert_eq!(
            ops("203.0.113.91", "Cloud-maintenance-key-0123456789abcdeX").status,
            401
        ); // WHAT: wrong keys. WHY: five free
    }
    assert_eq!(
        ops("203.0.113.91", key).status,
        429,
        "the guessing caller waits even with the right key"
    );
    assert_eq!(
        ops("203.0.113.90", key).status,
        200,
        "Fleet itself is not held up"
    );
}

#[test]
fn the_release_key_root_checks_updates_with_is_the_one_built_in() {
    let file = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/cloud/release-public-key.txt"
    ))
    .expect("root's copy of the release key"); // WHAT: the kit's copy. WHY: root checks every server update with it
    let listed: Vec<(String, String)> = file
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut parts = l.split_whitespace();
            (
                parts.next().unwrap_or_default().to_string(),
                parts.next().unwrap_or_default().to_string(),
            )
        })
        .collect(); // WHAT: each key line, name and hex. WHY: compared below
    let built_in: Vec<(String, String)> = hyperview_server::KEYS
        .iter()
        .map(|(n, k)| ((*n).to_string(), (*k).to_string()))
        .collect(); // WHAT: the keys this build trusts. WHY: root must trust exactly these
    assert_eq!(
        listed, built_in,
        "deploy/cloud/release-public-key.txt must list exactly the release keys built in"
    );
}

#[test]
fn a_cloud_server_does_not_start_where_the_internet_could_reach_it_directly() {
    let base = Config {
        cloud: Ok(true),
        tls: false,
        listen: "127.0.0.1:8714".parse().unwrap(),
        ..Config::default()
    }; // WHAT: the shipped cloud settings. WHY: each test below changes one
    assert!(hyperview_server::cloud::check_start(&base).is_ok());
    assert!(
        hyperview_server::cloud::check_start(&Config {
            listen: "0.0.0.0:8714".parse().unwrap(),
            ..base.clone()
        })
        .is_err(),
        "every address refused"
    );
    assert!(
        hyperview_server::cloud::check_start(&Config {
            listen: "[::]:8714".parse().unwrap(),
            ..base.clone()
        })
        .is_err(),
        "every IPv6 address refused"
    );
    assert!(
        hyperview_server::cloud::check_start(&Config {
            tls: true,
            ..base.clone()
        })
        .is_err(),
        "its own HTTPS refused"
    );
    assert!(
        hyperview_server::cloud::check_start(&Config {
            cloud: Err("yes".into()),
            ..base.clone()
        })
        .is_err(),
        "a switch that doesn't read refused"
    );
    assert!(
        hyperview_server::cloud::check_start(&Config {
            maintenance_key_sha256: Some("abc".into()),
            ..base.clone()
        })
        .is_err(),
        "a fingerprint that isn't one refused"
    );
    assert!(
        hyperview_server::cloud::check_start(&Config {
            cloud: Ok(false),
            listen: "0.0.0.0:8714".parse().unwrap(),
            tls: true,
            ..base
        })
        .is_ok(),
        "an office's own server is untouched"
    );
}

#[test]
fn an_administrators_invitation_is_made_only_for_an_address_and_a_month_at_most() {
    let cloud = start(|_| {});
    assert!(
        hyperview_server::api::invite_admin_here(&cloud.store(), "not an address", None).is_err()
    );
    assert!(
        hyperview_server::api::invite_admin_here(&cloud.store(), "owner@acme.test", Some(31))
            .is_err()
    );
    let (code, until) =
        hyperview_server::api::invite_admin_here(&cloud.store(), "Owner@Acme.test", Some(3))
            .unwrap(); // WHAT: three days. WHY: as asked
    assert!(!code.is_empty() && until.len() >= 10);
    let kept = cloud.store().invite(&code).unwrap().unwrap(); // WHAT: as kept. WHY: an administrator's, for that address
    assert_eq!(
        (kept.role.as_str(), kept.email.as_str()),
        ("admin", "owner@acme.test")
    );
}

#[test]
fn a_code_with_no_date_is_never_live_in_the_cloud() {
    let cloud = start(|store| {
        store.set_setting("joining", "closed").unwrap(); // WHAT: closed, as an office's data might arrive. WHY: the code below waits unused
        store
            .set_setting("join_code", "beam-brace-camber-deck-flange-1a2b")
            .unwrap(); // WHAT: an old code with no date. WHY: review L3
    });
    assert!(
        !cloud
            .store()
            .setting("join_until")
            .unwrap()
            .unwrap_or_default()
            .is_empty(),
        "the start dates any code kept with no date, joining closed or not"
    ); // WHAT: dated at the start. WHY: review L3
    let (sam, sams) = first_admin(&cloud); // WHAT: the administrator. WHY: changes joining below
    cloud.store().set_setting("join_until", "").unwrap(); // WHAT: the date taken off again, by hand. WHY: the two later guards are proven on their own
    let late = cloud.call(&Call { from: Some("203.0.113.70"), body: Some(json!({"code": "beam-brace-camber-deck-flange-1a2b", "name": "G", "email": "g@x.test", "password": PASSWORD})), ..Call::new("POST", "/api/v1/join") }); // WHAT: the undated code, while joining is closed. WHY: refused anyway
    assert_eq!(late.status, 403, "{}", late.body);
    let opened = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        body: Some(json!({"how": "code"})),
        ..Call::new("POST", "/api/v1/admin/joining")
    }); // WHAT: joining by code, the old code kept. WHY: review L3: it came back with no date
    assert_eq!(opened.status, 200, "{}", opened.body);
    assert!(
        !opened.body["until"].as_str().unwrap_or_default().is_empty(),
        "the kept code is given a date: {}",
        opened.body
    ); // WHAT: dated. WHY: in the cloud a live code always runs out
    cloud.store().set_setting("join_until", "").unwrap(); // WHAT: undated once more. WHY: the join's own refusal, proven on its own
    let undated = cloud.call(&Call { from: Some("203.0.113.71"), body: Some(json!({"code": "beam-brace-camber-deck-flange-1a2b", "name": "G", "email": "g@x.test", "password": PASSWORD})), ..Call::new("POST", "/api/v1/join") }); // WHAT: the code with no date, joining by code. WHY: never live in the cloud
    assert_eq!(undated.status, 403, "{}", undated.body);
}

#[test]
fn a_live_invitation_never_clears_its_holders_count_with_somebody_elses_email() {
    let cloud = start(|_| {});
    let (sam, sams) = first_admin(&cloud);
    let code = invite(&cloud, &sam, &sams, "dana@acme.test", "estimator"); // WHAT: a real invitation. WHY: its holder tries to use it to reset their count
    let guess = |n: u32| {
        cloud.call(&Call { from: Some("203.0.113.80"), body: Some(json!({"code": format!("beam-beam-beam-beam-beam-{n:04x}"), "name": "G", "email": "g@x.test", "password": PASSWORD})), ..Call::new("POST", "/api/v1/join") }).status
    }; // WHAT: a guess from one caller. WHY: below
    assert_eq!((guess(1), guess(2)), (403, 403)); // WHAT: two of the three free tries spent. WHY: the third is the invitation below
    let other = cloud.call(&Call {
        from: Some("203.0.113.80"),
        body: Some(join(
            &code,
            "G",
            "someone@else.test",
            PASSWORD,
            &computer(7),
        )),
        ..Call::new("POST", "/api/v1/join")
    }); // WHAT: the live invitation with somebody else's email. WHY: review L4: it cleared the count
    assert_eq!(other.status, 400, "{}", other.body); // WHAT: refused, the invitation reached. WHY: the case under test
    assert!(
        !other.body.to_string().contains("dana@acme.test"),
        "the bound address is never named: {}",
        other.body
    ); // WHAT: no address in the answer. WHY: review L4
    assert_eq!(guess(3), 429, "the caller's count was not cleared"); // WHAT: still waiting. WHY: the count is cleared only by an invitation used with its own email
}

#[test]
fn an_administrators_invitation_is_never_listed_and_invitations_are_long() {
    let cloud = start(|_| {});
    let (sam, sams) = first_admin(&cloud);
    let (admin_code, _) =
        hyperview_server::api::invite_admin_here(&cloud.store(), "boss@acme.test", None).unwrap(); // WHAT: a second administrator's invitation, made on the server. WHY: review L5
    let code = invite(&cloud, &sam, &sams, "dana@acme.test", "estimator"); // WHAT: an ordinary invitation. WHY: listed
    let listed = cloud.call(&Call {
        token: Some(&sam),
        device: Some(&sams),
        ..Call::new("GET", "/api/v1/admin/invites")
    }); // WHAT: the list. WHY: below
    let codes: Vec<&str> = listed
        .body
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["code"].as_str())
        .collect(); // WHAT: the codes listed. WHY: checked
    assert_eq!(
        codes,
        vec![code.as_str()],
        "only the ordinary invitation is listed"
    ); // WHAT: the administrator's invitation left out. WHY: review L5: anybody signed in as an administrator on an ordinary computer could read it
    for made in [code.as_str(), admin_code.as_str()] {
        assert_eq!(
            made.split('-').count(),
            7,
            "{made}: five words and two hex groups"
        ); // WHAT: the longer shape. WHY: review L4: an invitation is pasted, so it carries 32 more bits
    }
}

/// A cloud server whose signed licence switches on `modules`, signed with a
/// key only this test trusts.
fn start_licensed(modules: &[&str]) -> Cloud {
    use ed25519_dalek::Signer as _; // WHAT: signing. WHY: the licence is really signed
    let key = ed25519_dalek::SigningKey::from_bytes(&[11u8; 32]); // WHAT: a made-up licence key. WHY: only this test's server trusts it
    let mut licence = hub::license::License {
        id: "evl_cloud".into(),
        company: "Acme Steel".into(),
        edition: hub::license::Edition::Office,
        users: 0,
        updates_through: "2099-12-31".into(),
        issued: "2026-12-09".into(),
        note: String::new(),
        modules: modules
            .iter()
            .map(std::string::ToString::to_string)
            .collect(),
        key: "cloud-test-2026".into(),
        signature: String::new(),
    }; // WHAT: the company's licence. WHY: the parts are switched on by it, in the cloud as anywhere
    licence.signature = hub::update::hex(&key.sign(&licence.signing_payload()).to_bytes()); // WHAT: signed. WHY: an unsigned licence switches nothing on
    let text = serde_json::to_string(&licence).unwrap(); // WHAT: as it is installed. WHY: below
    let keys = vec![(
        "cloud-test-2026".to_string(),
        key.verifying_key().to_bytes(),
    )]; // WHAT: the test's key, trusted by the cloud server. WHY: it checks the licence as it starts
    start_with(
        move |store| store.set_setting("license", &text).unwrap(), // WHAT: the signed licence, kept where the server keeps it. WHY: the cloud server starts with it and checks it against the test's key
        move |config| config.license_keys_for_tests = keys,
    )
}

#[test]
fn the_cad_and_archetype_parts_run_on_the_same_cloud_server_when_licensed() {
    let both = start_licensed(&["cad", "archetype"]); // WHAT: a company licensed for CAD and Archetype. WHY: one server per company carries all three (Creede, 2026-12-09)
    let (sam, sams) = first_admin(&both);
    for path in ["/api/v1/cad/drawings", "/api/v1/archetype/jobs"] {
        let answer = both.call(&Call {
            token: Some(&sam),
            device: Some(&sams),
            ..Call::new("GET", path)
        }); // WHAT: each part, through the front. WHY: the same door as View's
        assert_eq!(answer.status, 200, "{path}: {}", answer.body);
        assert_eq!(
            answer.strict.as_deref(),
            Some("max-age=31536000"),
            "{path} answers over HTTPS only too"
        ); // WHAT: HSTS. WHY: one door for every part
    }
    let plain = both.call(&Call {
        from: None,
        token: Some(&sam),
        device: Some(&sams),
        ..Call::new("GET", "/api/v1/cad/drawings")
    }); // WHAT: CAD's route straight to the server, no front. WHY: refused like every route
    assert_eq!(plain.status, 426);
    let view_only = start(|_| {}); // WHAT: a company with no licence for them. WHY: the parts aren't there
    let (sam, sams) = first_admin(&view_only);
    for path in ["/api/v1/cad/drawings", "/api/v1/archetype/jobs"] {
        assert_eq!(
            view_only
                .call(&Call {
                    token: Some(&sam),
                    device: Some(&sams),
                    ..Call::new("GET", path)
                })
                .status,
            404,
            "{path} without the licence"
        ); // WHAT: not there. WHY: licence-gated, as on an office's own server
    }
}
