//! What an estimating system needs from the server, run for real over a
//! socket: the same bid is always the same project, the same drawing is never
//! stored twice, a drawing issued again brings its takeoff with it, a finished
//! bid is put away rather than destroyed, and a pull says exactly how many of
//! everything there are.

use std::sync::Arc;

use hub::Client;
use hyperview_server::api::{self, Server};
use hyperview_server::{auth, Config, Store};
use rusqlite::params;
use serde_json::{json, Value};

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Scratch {
        let n: u64 = rand::random();
        let path = std::env::temp_dir().join(format!("hyperview-program-{n:016x}"));
        std::fs::create_dir_all(&path).expect("a scratch directory");
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Running {
    base: String,
    token: String,
    scratch: Scratch,
    _runtime: tokio::runtime::Runtime,
}

fn start() -> Running {
    let scratch = Scratch::new();
    let config = Config {
        name: "Example Steel".into(),
        data: scratch.0.clone(),
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Config::default()
    };
    let store = Store::open(&config.database(), &config.blobs()).expect("a store");
    let hashed = auth::hash_password("brace-gusset-purlin-shim-42").unwrap();
    // The office's first person was added before licensing began, so it is a
    // founding install whatever today's date is.
    store
        .with(|db| {
            db.execute(
                "INSERT INTO people (id, name, email, password, role, created)
                 VALUES (?1, 'Sam', 'sam@example.com', ?2, 'admin', ?3)",
                params![api::fresh_id("usr"), hashed, "2026-09-01T00:00:00Z"],
            )?;
            Ok(())
        })
        .unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind(config.listen))
        .expect("a socket");
    let address = listener.local_addr().expect("an address");
    let app = api::router(Arc::new(Server::new(store, config)));
    runtime.spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{address}");
    let mut client = Client::new(&base);
    client.sign_in("sam@example.com", "brace-gusset-purlin-shim-42").expect("sign in");
    Running {
        base,
        token: client.token().unwrap().to_string(),
        scratch,
        _runtime: runtime,
    }
}

impl Running {
    fn get(&self, path: &str) -> Value {
        ureq::get(&format!("{}/api/v1{path}", self.base))
            .set("Authorization", &format!("Bearer {}", self.token))
            .call()
            .unwrap_or_else(|e| panic!("GET {path}: {e}"))
            .into_json()
            .unwrap()
    }

    fn post(&self, path: &str, body: Value) -> Value {
        ureq::post(&format!("{}/api/v1{path}", self.base))
            .set("Authorization", &format!("Bearer {}", self.token))
            .send_json(body)
            .unwrap_or_else(|e| panic!("POST {path}: {e}"))
            .into_json()
            .unwrap()
    }

    fn upload(&self, project: &str, name: &str, bytes: &[u8], carry: bool) -> hub::DrawingSet {
        self.upload_in(project, name, None, bytes, carry).expect("upload")
    }

    /// An upload from one of the job's own folders; what the server said when it refused one.
    fn upload_in(
        &self,
        project: &str,
        name: &str,
        folder: Option<&str>,
        bytes: &[u8],
        carry: bool,
    ) -> Result<hub::DrawingSet, (u16, String)> {
        let boundary = "----hyperviewprogram";
        let mut body: Vec<u8> = Vec::new();
        let mut field = |k: &str, v: &str| {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n")
                    .as_bytes(),
            );
        };
        field("project", project);
        field("name", name);
        if let Some(folder) = folder {
            field("folder", folder);
        }
        if carry {
            field("carry_forward", "1");
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
                 filename=\"{name}\"\r\nContent-Type: application/pdf\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        match ureq::post(&format!("{}/api/v1/sets", self.base))
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
            .send_bytes(&body)
        {
            Ok(answer) => Ok(answer.into_json().expect("a drawing set")),
            Err(ureq::Error::Status(code, answer)) => Err((code, answer.into_string().unwrap_or_default())),
            Err(e) => panic!("upload: {e}"),
        }
    }

    /// A POST the server refuses: its status and what it said.
    fn refused(&self, path: &str, body: Value) -> (u16, String) {
        match ureq::post(&format!("{}/api/v1{path}", self.base))
            .set("Authorization", &format!("Bearer {}", self.token))
            .send_json(body)
        {
            Ok(_) => panic!("POST {path} was taken"),
            Err(ureq::Error::Status(code, answer)) => (code, answer.into_string().unwrap_or_default()),
            Err(e) => panic!("POST {path}: {e}"),
        }
    }

    fn push(&self, set: &str, markups: &[String]) {
        let list: Vec<Value> = markups
            .iter()
            .map(|d| json!({ "page": 0, "dictionary": d }))
            .collect();
        self.post(&format!("/sets/{set}/markups"), Value::Array(list));
    }

    /// What the assistant would be told: one tool call on the server's MCP.
    fn mcp(&self, tool: &str, arguments: &Value) -> String { // WHAT: the tool's arguments, lent. WHY: only written into the request
        let said: Value = ureq::post(&format!("{}/mcp", self.base))
            .set("Authorization", &format!("Bearer {}", self.token))
            .send_json(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                               "params": { "name": tool, "arguments": arguments } }))
            .unwrap_or_else(|e| panic!("MCP {tool}: {e}"))
            .into_json()
            .unwrap();
        said.pointer("/result/content/0/text").and_then(|t| t.as_str()).unwrap_or_default().to_string()
    }

    fn set_scale(&self, set: &str) {
        let db = rusqlite::Connection::open(self.scratch.0.join("hyperview.sqlite")).unwrap();
        db.execute(
            "UPDATE sheets SET scale = '1/4\" = 1''-0\"' WHERE set_id = ?1",
            params![set],
        )
        .unwrap();
    }
}

/// A one-page drawing of the given size. `mark` changes the bytes without
/// changing the drawing, the way a re-issue does.
fn a_drawing(width: u32, height: u32, mark: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("%PDF-1.7\n%{mark}\n").as_bytes());
    let mut offsets = Vec::new();
    for body in [
        "1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n".to_string(),
        "2 0 obj\n<</Type/Pages/Kids[3 0 R]/Count 1>>\nendobj\n".to_string(),
        format!("3 0 obj\n<</Type/Page/Parent 2 0 R/MediaBox[0 0 {width} {height}]>>\nendobj\n"),
    ] {
        offsets.push(out.len());
        out.extend_from_slice(body.as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1)
            .as_bytes(),
    );
    out
}

fn encoded(m: annot::Markup) -> String {
    use base64::Engine;
    let mut bytes = Vec::new();
    pdf::write::write_object(&pdf::Object::Dict(m.dict), &mut bytes);
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A W12x26, `points` long, standing for `quantity` beams.
fn a_beam(points: f64, quantity: f64) -> String {
    let mut m = annot::Markup::new(annot::Subtype::Line);
    m.set("IT", pdf::Object::name("LineDimension"));
    m.set_subject("W12x26");
    m.set_line([100.0, 100.0], [100.0 + points, 100.0]);
    if (quantity - 1.0).abs() > f64::EPSILON { // WHAT: a quantity other than one. WHY: only then is it written, as the viewer does
        m.set("HVQuantity", pdf::Object::real(quantity));
    }
    encoded(m)
}

/// A moment-connection count of `clicks`.
fn moments(clicks: usize) -> String {
    let mut m = annot::Markup::new(annot::Subtype::Polygon);
    m.set("IT", pdf::Object::name("PolygonCount"));
    m.set_subject("Moment Conn");
    let points: Vec<[f64; 2]> = (0..u32::try_from(clicks).unwrap()).map(|i| [200.0 + 20.0 * f64::from(i), 300.0]).collect(); // WHAT: one point a click, 20 apart. WHY: a count markup's vertices
    m.set_vertices(&points);
    m.set("NumCounts", pdf::Object::Int(i64::try_from(clicks).unwrap())); // WHAT: the count it says. WHY: as the viewer writes it
    encoded(m)
}

fn every_markup(pull: &Value) -> Vec<Value> {
    pull["results"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["markups"]["Markups"].as_array().cloned().unwrap_or_default())
        .collect()
}

#[test]
fn the_same_bid_is_always_the_same_project_and_putting_it_away_destroys_nothing() {
    let server = start();
    let first = server.post(
        "/projects",
        json!({ "number": "2630", "name": "Riverside Medical", "reference": "fabwire:bid:2630" }),
    );
    let again = server.post(
        "/projects",
        json!({ "number": "2630", "name": "Riverside Medical Center", "reference": "fabwire:bid:2630" }),
    );
    assert_eq!(first["id"], again["id"], "a retried push must not make a second job");
    assert_eq!(again["name"], "Riverside Medical Center", "a renamed bid renames its project");
    let id = first["id"].as_str().unwrap().to_string();
    let set = server.upload(&id, "S-101", &a_drawing(3024, 2160, "a"), false);
    server.push(&set.id, &[a_beam(720.0, 1.0)]);

    let put_away = server.post(&format!("/projects/{id}/archive"), json!({}));
    assert!(put_away["archived"].is_string());
    let listed = server.get("/projects");
    assert!(
        listed.as_array().unwrap().iter().all(|p| p["id"] != id.as_str()),
        "an archived job is off the list"
    );
    let everything = server.get("/projects?all=1");
    assert!(everything.as_array().unwrap().iter().any(|p| p["id"] == id.as_str()));
    // Nothing on it changed.
    let pull = server.get(&format!("/projects/{id}/markuplist"));
    assert_eq!(every_markup(&pull).len(), 1, "archiving is not deleting");
    assert!(pull["archived"].is_string());

    // Pushing to it again brings it back.
    let back = server.post(
        "/projects",
        json!({ "number": "2630", "name": "", "reference": "fabwire:bid:2630" }),
    );
    assert_eq!(back["id"], id.as_str());
    assert!(back.get("archived").is_none() || back["archived"].is_null());
    assert_eq!(back["name"], "Riverside Medical Center", "a blank name keeps the one it had");
}

#[test]
fn the_same_drawing_twice_is_one_drawing() {
    let server = start();
    let project = server.post("/projects", json!({ "number": "2631", "name": "Shop" }));
    let id = project["id"].as_str().unwrap();
    let bytes = a_drawing(3024, 2160, "same");
    let first = server.upload(id, "S-101 Framing.pdf", &bytes, true);
    assert!(!first.already_here);
    let second = server.upload(id, "S-101 Framing.pdf", &bytes, true);
    assert!(second.already_here, "the second push of the same bytes is the first set");
    assert_eq!(second.id, first.id);
    let sets = server.get(&format!("/projects/{id}/sets"));
    assert_eq!(sets.as_array().unwrap().len(), 1);
}

#[test]
fn a_drawing_issued_again_brings_its_takeoff_and_says_it_needs_a_look() {
    let server = start();
    let project = server.post("/projects", json!({ "number": "2632", "name": "Addendum" }));
    let id = project["id"].as_str().unwrap();
    let old = server.upload(id, "S-201.pdf", &a_drawing(3024, 2160, "rev0"), true);
    server.set_scale(&old.id);
    // Two forty-foot beams drawn as one markup standing for two, and a count
    // of seven moment connections.
    server.push(&old.id, &[a_beam(720.0, 2.0), moments(7)]);
    let before = server.get(&format!("/projects/{id}/stamp"));

    let new = server.upload(id, "s-201", &a_drawing(3024, 2160, "rev1"), true);
    assert_eq!(new.supersedes.as_deref(), Some(old.id.as_str()));
    assert_eq!(new.carried_forward, 2, "{:?}", new.carry_note);
    assert!(new.carry_note.is_none());
    server.set_scale(&new.id);

    let after = server.get(&format!("/projects/{id}/stamp"));
    assert_ne!(before["stamp"], after["stamp"], "a re-issue changes the stamp");
    assert_eq!(after["superseded"], 1);
    assert_eq!(after["carried_forward"], 2);

    let pull = server.get(&format!("/projects/{id}/markuplist"));
    assert_eq!(pull["results"].as_array().unwrap().len(), 1, "only the issue that counts");
    assert_eq!(pull["superseded"][0]["set"], old.id.as_str());
    assert_eq!(pull["superseded"][0]["markups"], 2, "and the old one says what it still holds");
    let markups = every_markup(&pull);
    let beam = markups.iter().find(|m| m["Subject"] == "W12x26").expect("the beam");
    let count = markups.iter().find(|m| m["Subject"] == "Moment Conn").expect("the count");
    assert_eq!(beam["Hyperview"]["Each"], 2.0, "two beams");
    assert!((beam["Hyperview"]["LengthFt"].as_f64().unwrap() - 40.0).abs() < 1e-6);
    // WHAT: the sheet's unit known. WHY: the feet sent are real feet.
    assert_eq!(beam["Hyperview"]["UnitKnown"], true);
    // WHAT: the sheet's own unit sent. WHY: a reader sees what was converted.
    assert!(beam["Hyperview"]["Unit"].is_string());
    assert_eq!(count["Hyperview"]["Each"], 7.0, "seven connections, exactly");
    assert_eq!(count["Hyperview"]["Kind"], "Count");
    for m in &markups {
        assert_eq!(m["Hyperview"]["CarriedForward"], true);
        assert_eq!(m["Hyperview"]["NeedsCheck"], true);
        assert_eq!(m["Status"], "Carried forward — check");
    }
    // The old issue still has its own, untouched.
    let everything = server.get(&format!("/projects/{id}/markuplist?all=1"));
    assert_eq!(everything["results"].as_array().unwrap().len(), 2);

    // And the assistant, asking the office, is told which issue counts and what
    // still needs a look — by the job number, which is what people say.
    let sets = server.mcp("list_sets", &json!({ "project": "2632" })); // WHAT: the job's sets. WHY: found by its number
    assert!(sets.contains("2 drawing set(s), 1 current"), "{sets}");
    assert!(sets.contains("NOT the job's quantities"), "{sets}");
    assert!(sets.contains(&format!("superseded by {} [id {}]", new.name, new.id)), "{sets}");
    assert!(sets.contains("2 markup(s) carried forward"), "{sets}");
    let current = sets.find(&new.id).unwrap();
    let old_at = sets.find(&format!("[id {}]", old.id)).unwrap();
    assert!(current < old_at, "the issue that counts comes first: {sets}");
    let jobs = server.mcp("list_projects", &json!({})); // WHAT: the jobs. WHY: listed
    assert!(jobs.contains("2632  Addendum  —  1 current drawing set(s)"), "{jobs}");
}

#[test]
fn a_takeoff_is_never_carried_onto_a_sheet_that_changed() {
    let server = start();
    let project = server.post("/projects", json!({ "number": "2633", "name": "Resized" }));
    let id = project["id"].as_str().unwrap();
    let old = server.upload(id, "S-301", &a_drawing(3024, 2160, "rev0"), true);
    server.push(&old.id, &[moments(3)]);
    let new = server.upload(id, "S-301", &a_drawing(2592, 1728, "rev1"), true);
    assert_eq!(new.carried_forward, 0);
    let note = new.carry_note.expect("it says why");
    assert!(note.contains("changed size"), "{note}");

    // Asked not to carry, nothing is carried and nothing is said.
    let project = server.post("/projects", json!({ "number": "2634", "name": "Plain" }));
    let id = project["id"].as_str().unwrap();
    let old = server.upload(id, "S-401", &a_drawing(3024, 2160, "rev0"), false);
    server.push(&old.id, &[moments(3)]);
    let new = server.upload(id, "S-401", &a_drawing(3024, 2160, "rev1"), false);
    assert_eq!(new.supersedes.as_deref(), Some(old.id.as_str()));
    assert_eq!(new.carried_forward, 0);
    assert!(new.carry_note.is_none());
}

#[test]
fn the_stamp_moves_when_a_markup_does_and_not_otherwise() {
    let server = start();
    let project = server.post("/projects", json!({ "number": "2635", "name": "Stamp" }));
    let id = project["id"].as_str().unwrap();
    let set = server.upload(id, "S-501", &a_drawing(3024, 2160, "x"), false);
    let a = server.get(&format!("/projects/{id}/stamp"));
    let b = server.get(&format!("/projects/{id}/stamp"));
    assert_eq!(a["stamp"], b["stamp"], "reading changes nothing");
    server.push(&set.id, &[moments(1)]);
    let c = server.get(&format!("/projects/{id}/stamp"));
    assert_ne!(a["stamp"], c["stamp"]);
    assert_eq!(c["markups"], 1);
}

#[test]
fn an_office_whose_trial_ended_keeps_everything_readable_and_only_sharing_pauses() {
    let server = start();
    let project = server.post("/projects", json!({ "number": "2640", "name": "Trial" }));
    let id = project["id"].as_str().unwrap().to_string();
    let set = server.upload(&id, "S-101.pdf", &a_drawing(3024, 2160, "t"), false);
    server.push(&set.id, &[moments(3)]);

    // A server set up before licensing starts an ordinary trial: founding is a signed licence now, never decided by the
    // server itself (audit, 2026-11-11: a clock set back made any server founding).
    let standing = server.get("/license");
    assert_eq!(standing["state"], "trial", "{standing}");
    assert_eq!(standing["sharing"], true);

    // Make this one an ordinary office whose trial ended long ago.
    {
        let db = rusqlite::Connection::open(server.scratch.0.join("hyperview.sqlite")).unwrap();
        db.execute("DELETE FROM settings WHERE key = 'founding_install'", []).unwrap();
        db.execute(
            "UPDATE settings SET value = '2026-01-01T00:00:00Z' WHERE key = 'licensing_began'",
            [],
        )
        .unwrap();
    }
    let standing = server.get("/license");
    assert_eq!(standing["state"], "unlicensed", "{standing}");
    assert_eq!(standing["sharing"], false);
    assert!(standing["message"].as_str().unwrap().contains("Nothing is deleted"));

    // Everything already there still reads and exports.
    let pull = server.get(&format!("/projects/{id}/markuplist"));
    assert_eq!(every_markup(&pull).len(), 1);
    let csv = ureq::get(&format!("{}/api/v1/sets/{}/takeoff.csv", server.base, set.id))
        .set("Authorization", &format!("Bearer {}", server.token))
        .call()
        .expect("the takeoff still exports");
    assert_eq!(csv.status(), 200);

    // Sharing new work is refused in words, never with a sign-out.
    let refused = ureq::post(&format!("{}/api/v1/projects", server.base))
        .set("Authorization", &format!("Bearer {}", server.token))
        .send_json(json!({ "number": "2641", "name": "New" }));
    match refused {
        Err(ureq::Error::Status(403, response)) => {
            let body: Value = response.into_json().unwrap();
            assert_eq!(body["error"], "license_needed");
            assert!(body["message"].as_str().unwrap().contains("paused"));
        }
        other => panic!("expected 403 license_needed, got {other:?}"),
    }
    // Nobody is signed out: the same token still reads.
    assert_eq!(server.get("/me")["email"], "sam@example.com");

    // A license that nobody signed changes nothing.
    let forged = ureq::post(&format!("{}/api/v1/license", server.base))
        .set("Authorization", &format!("Bearer {}", server.token))
        .send_json(json!({ "license": "{\"id\":\"evl_1\",\"company\":\"Me\",\"edition\":\"office\",\"users\":0,\"updates_through\":\"forever\",\"issued\":\"2026-11-02\",\"key\":\"mesafab-2026\",\"signature\":\"00\"}" }));
    assert!(matches!(forged, Err(ureq::Error::Status(400, _))), "{forged:?}");
    assert_eq!(server.get("/license")["state"], "unlicensed");
}

// ---- being told instead of asking -----------------------------------------

/// A program listening for notices, as `FabWire` would: every request that
/// arrives, as (headers, body), answered 200.
fn a_listener() -> (String, std::sync::mpsc::Receiver<(String, String)>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hooks/excalibur", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
                head.push_str(&line);
            }
            let mut body = vec![0u8; length];
            let _ = reader.read_exact(&mut body);
            let mut stream = stream;
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = tx.send((head, String::from_utf8_lossy(&body).into_owned()));
        }
    });
    (url, rx)
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

#[test]
fn fabwire_is_told_when_a_takeoff_changes_and_can_prove_who_told_it() {
    let server = start();
    let (url, heard) = a_listener();
    let notice = server.post("/notices", json!({ "url": url }));
    let secret = notice["secret"].as_str().expect("the secret, this once").to_string();
    let id = notice["id"].as_str().unwrap().to_string();

    let project = server.post("/projects", json!({ "number": "2640", "name": "Riverside", "reference": "fabwire:bid:2640" }));
    let set = server.upload(project["id"].as_str().unwrap(), "S-101.pdf", &a_drawing(3024, 2160, "n"), false);
    // Two pushes close together: one notice, saying where things ended up.
    server.push(&set.id, &[a_beam(720.0, 1.0)]);
    server.push(&set.id, &[moments(3)]);

    let (headers, body) = heard.recv_timeout(std::time::Duration::from_secs(20)).expect("a notice arrives"); // WHAT: the notice's headers and body. WHY: named apart from `heard`, the listener
    assert_eq!(header(&headers, "X-Excalibur-Event"), Some("markups.changed")); // WHAT: the notice says what it is. WHY: the event header
    let signed = header(&headers, "X-Excalibur-Signature").expect("it is signed"); // WHAT: and is signed. WHY: checked below
    assert_eq!(signed, format!("sha256={}", hyperview_server::notices::sign(&secret, body.as_bytes())));
    let said: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(said["set"], set.id.as_str());
    assert_eq!(said["reference"], "fabwire:bid:2640", "in FabWire's own terms");
    assert_eq!(said["revision"], 2, "both pushes, one notice");
    assert!(said.get("markups").is_none(), "no takeoff travels with it");
    assert!(
        heard.recv_timeout(std::time::Duration::from_secs(4)).is_err(),
        "the second push didn't make a second notice"
    );

    // The list says how it went, and never shows the secret again.
    let listed = server.get("/notices");
    assert_eq!(listed[0]["last_status"], "delivered");
    assert!(listed[0].get("secret").is_none());

    // A test sends a ping straight away.
    let tried = server.post(&format!("/notices/{id}/test"), json!({}));
    assert_eq!(tried["status"], "delivered");
    let (headers, _) = heard.recv_timeout(std::time::Duration::from_secs(10)).expect("the ping"); // WHAT: the ping's headers. WHY: likewise
    assert_eq!(header(&headers, "X-Excalibur-Event"), Some("ping")); // WHAT: the ping says it is one. WHY: the event header

    server.post(&format!("/notices/{id}/remove"), json!({}));
    assert_eq!(server.get("/notices").as_array().unwrap().len(), 0);
}

#[test]
fn a_notice_address_has_to_be_a_web_address() {
    let server = start();
    let refused = ureq::post(&format!("{}/api/v1/notices", server.base))
        .set("Authorization", &format!("Bearer {}", server.token))
        .send_json(json!({ "url": "file:///etc/passwd" }));
    assert!(refused.is_err());
}

#[test]
fn a_bid_goes_where_the_office_keeps_it_and_moves_when_it_is_won_or_lost() {
    let server = start();
    let bid = server.post(
        "/projects",
        json!({ "number": "B-7", "name": "Hangar", "reference": "erp:bid:7", "place": "Bids/2026" }),
    );
    assert_eq!(bid["place"], "Bids/2026");
    let id = bid["id"].as_str().unwrap().to_string();
    let again = server.post("/projects", json!({ "number": "B-7", "name": "Hangar", "reference": "erp:bid:7" }));
    assert_eq!((again["id"].as_str(), again["place"].as_str()), (Some(id.as_str()), Some("Bids/2026")), "asked again without a place, it stays");
    let won = server.post(
        "/projects",
        json!({ "number": "2640", "name": "Hangar", "reference": "erp:bid:7", "place": "Active Jobs" }),
    );
    assert_eq!((won["id"].as_str(), won["place"].as_str()), (Some(id.as_str()), Some("Active Jobs")), "a bid won moves to the jobs");
    let finished = server.post(&format!("/projects/{id}/place"), json!({ "place": "  Past Jobs \\ 2026 / Cancelled " }));
    assert_eq!(finished["place"], "Past Jobs/2026/Cancelled", "a backslash is a folder too, and spaces around a name don't count");
    let listed = server.get("/projects");
    assert_eq!(listed.as_array().unwrap().iter().find(|p| p["id"] == id.as_str()).unwrap()["place"], "Past Jobs/2026/Cancelled");
    let plain = server.post("/projects", json!({ "number": "2641", "name": "Shed" }));
    assert!(plain.get("place").is_none(), "a project nobody placed is with the others");
    let back = server.post(&format!("/projects/{id}/place"), json!({ "place": null }));
    assert!(back.get("place").is_none(), "no place puts it back with the others");
    let set = server.upload(&id, "S-101", &a_drawing(3024, 2160, "a"), false);
    server.push(&set.id, &[a_beam(720.0, 1.0)]);
    server.post(&format!("/projects/{id}/place"), json!({ "place": "Lost Bids/2026" }));
    assert_eq!(every_markup(&server.get(&format!("/projects/{id}/markuplist"))).len(), 1, "moving it changes nothing on it");

    for bad in ["Bids//2026", "Bids/../Active Jobs", "./Bids", "Bids/\u{7}2026"] {
        let (code, said) = server.refused(&format!("/projects/{id}/place"), json!({ "place": bad }));
        assert_eq!(code, 400, "{bad} was taken");
        assert!(said.contains("place"), "{said}");
    }
    let (code, _) = server.refused("/projects", json!({ "number": "B-8", "name": "Annex", "place": "Bids/" }));
    assert_eq!(code, 400);
    let deep = vec!["a"; 13].join("/");
    assert_eq!(server.refused(&format!("/projects/{id}/place"), json!({ "place": deep })).0, 400, "thirteen folders deep");
    assert_eq!(server.refused("/projects/prj_none/place", json!({ "place": "Bids" })).0, 404);
}

#[test]
fn a_drawing_keeps_its_folder_and_one_issued_again_replaces_only_the_one_in_the_same_folder() {
    let server = start();
    let project = server.post("/projects", json!({ "number": "2633", "name": "Depot", "place": "Active Jobs" }));
    let id = project["id"].as_str().unwrap();
    let approval = "10 SHOP DRAWINGS/10.1 FOR APPROVAL";
    let first = server.upload_in(id, "S-101", Some(approval), &a_drawing(3024, 2160, "approval"), false).unwrap();
    assert_eq!(first.folder.as_deref(), Some(approval));
    let fabrication =
        server.upload_in(id, "S-101", Some("10 SHOP DRAWINGS\\10.4 FOR FABRICATION"), &a_drawing(3024, 2160, "fab"), false).unwrap();
    assert_eq!(fabrication.folder.as_deref(), Some("10 SHOP DRAWINGS/10.4 FOR FABRICATION"));
    assert_eq!(fabrication.supersedes, None, "the same name in another folder is another drawing");
    let revised =
        server.upload_in(id, "s-101.pdf", Some(" 10 shop drawings /10.1  for approval"), &a_drawing(3024, 2160, "rev 1"), true).unwrap();
    assert_eq!(revised.supersedes.as_deref(), Some(first.id.as_str()), "the same folder, whatever its case: the issue before");
    assert_eq!(revised.folder.as_deref(), Some(approval), "and in the folder as it was first written");
    let loose = server.upload_in(id, "S-101", None, &a_drawing(3024, 2160, "loose"), false).unwrap();
    assert_eq!((loose.supersedes, loose.folder), (None, None), "no folder: the project's own");

    let sets = server.get(&format!("/projects/{id}/sets"));
    let mut folders: Vec<String> = sets.as_array().unwrap().iter().map(|s| s["folder"].as_str().unwrap_or("").to_string()).collect();
    folders.sort();
    assert_eq!(folders, ["", approval, "10 SHOP DRAWINGS/10.4 FOR FABRICATION"]);
    let again = server.upload_in(id, "S-101", Some("Somewhere else"), &a_drawing(3024, 2160, "fab"), false).unwrap();
    assert!(again.already_here, "the same bytes are the drawing already here, wherever they were sent from");
    assert_eq!(again.id, fabrication.id);

    // A drawing sent before folders were is the one a drawing of its name
    // from a folder replaces, its takeoff with it.
    let old = server.upload(id, "A-101", &a_drawing(3024, 2160, "before folders"), false);
    server.push(&old.id, &[a_beam(720.0, 1.0)]);
    let foldered = server.upload_in(id, "A-101", Some("01 Drawings"), &a_drawing(3024, 2160, "a-101 rev 1"), true).unwrap();
    assert_eq!((foldered.supersedes.as_deref(), foldered.folder.as_deref(), foldered.carried_forward), (Some(old.id.as_str()), Some("01 Drawings"), 1));

    let (code, said) = server.upload_in(id, "S-102", Some("10 SHOP DRAWINGS//10.1"), &a_drawing(3024, 2160, "x"), false).unwrap_err();
    assert_eq!(code, 400);
    assert!(said.contains("folder"), "{said}");
}

/// A beam `points` long carrying the scale the viewer measured it with, as
/// the viewer writes every measurement on a sheet it calibrated.
fn a_calibrated_beam(points: f64) -> String {
    let mut m = annot::Markup::new(annot::Subtype::Line); // WHAT: a line markup. WHY: a length tool makes one
    m.set("IT", pdf::Object::name("LineDimension")); // WHAT: a length. WHY: as the viewer marks it
    m.set_subject("W10x22"); // WHAT: the office's beam. WHY: the shape on the bid that came back unscaled
    m.set_line([100.0, 100.0], [100.0 + points, 100.0]); // WHAT: its two ends. WHY: its length on paper
    m.set("Measure", pdf::Object::Dict(annot::measure::imperial(48.0, "calibrated, 1/4\" = 1'-0\"", 16).write())); // WHAT: the calibration, carried on the markup. WHY: hyperview's sheet.rs writes it on every measurement
    encoded(m)
}

#[test]
fn a_markup_measured_on_a_sheet_calibrated_in_the_viewer_comes_back_scaled() {
    // An office, 2026-11-24: 17 markups on a sheet calibrated in the viewer came
    // back to Fabwire as "their sheet has no scale", and were left out.
    let server = start(); // WHAT: a server. WHY: over the wire
    let project = server.post("/projects", json!({ "number": "2655", "name": "Pueblo West" })); // WHAT: a bid's project. WHY: pulled whole
    let id = project["id"].as_str().unwrap(); // WHAT: its id. WHY: the routes take it
    let set = server.upload(id, "S-501.pdf", &a_drawing(3024, 2160, "rev0"), false); // WHAT: a drawing whose sheet names no scale. WHY: the server's sheet has none; the viewer calibrated it
    server.push(&set.id, &[a_calibrated_beam(720.0), a_beam(720.0, 1.0)]); // WHAT: one markup with its calibration, one with none. WHY: only the first has a scale anywhere
    let pull = server.get(&format!("/projects/{id}/markuplist")); // WHAT: the pull, as Fabwire asks. WHY: what it reads
    let markups = every_markup(&pull); // WHAT: its markups. WHY: checked one by one
    let calibrated = markups.iter().find(|m| m["Subject"] == "W10x22").expect("the calibrated beam"); // WHAT: the one measured with a scale. WHY: the bug
    assert_eq!(calibrated["Hyperview"]["Scaled"], true, "measured with the scale it carries"); // WHAT: scaled. WHY: the viewer measured it so
    assert!((calibrated["Hyperview"]["LengthFt"].as_f64().unwrap() - 40.0).abs() < 0.01, "720 points at 1/4\" is 40 ft, as the written scale rounds it: {calibrated}"); // WHAT: the right feet. WHY: the number the viewer shows
    let bare = markups.iter().find(|m| m["Subject"] == "W12x26").expect("the bare beam"); // WHAT: the one with no scale anywhere. WHY: still told apart
    assert_eq!(bare["Hyperview"]["Scaled"], false, "nothing is estimated"); // WHAT: unscaled. WHY: never guessed
    assert!(bare["Hyperview"]["LengthFt"].is_null(), "absent, never zero"); // WHAT: no number. WHY: the same rule
    let takeoff = server.get(&format!("/sets/{}/takeoff", set.id)); // WHAT: the set's takeoff. WHY: the same scale rule there
    assert_eq!(takeoff["left_out"], 1, "only the bare beam is left out: {takeoff}"); // WHAT: one left out. WHY: the calibrated one counts
}

/// A calibrated scale, written as PDF and base64, as the viewer sends it.
fn a_calibration() -> String {
    use base64::Engine;
    let mut bytes = Vec::new(); // WHAT: the /Measure's bytes. WHY: as the viewer writes it
    pdf::write::write_object(&pdf::Object::Dict(annot::measure::imperial(48.0, "calibrated, 1/4\" = 1'-0\"", 16).write()), &mut bytes); // WHAT: 1/4" = 1'-0", calibrated. WHY: what Set Scale... makes
    base64::engine::general_purpose::STANDARD.encode(bytes) // WHAT: base64. WHY: as markups travel
}

#[test]
fn a_scale_set_in_the_viewer_is_kept_by_the_office_and_measures_the_takeoff() {
    // An office, 2026-11-24: the scale set on p.25 lived only in one seat's
    // downloaded copy. The next open downloaded the drawing again without it,
    // and the server's takeoff never had it.
    let server = start(); // WHAT: a server. WHY: over the wire
    let project = server.post("/projects", json!({ "number": "2656", "name": "Pueblo West" })); // WHAT: a project. WHY: pulled whole
    let id = project["id"].as_str().unwrap(); // WHAT: its id. WHY: the routes take it
    let set = server.upload(id, "S-525.pdf", &a_drawing(3024, 2160, "rev0"), false); // WHAT: a sheet naming no scale. WHY: as p.25
    server.push(&set.id, &[a_beam(720.0, 1.0)]); // WHAT: a beam drawn before the scale was set, carrying none. WHY: the hardest case
    let before = server.get(&format!("/projects/{id}/stamp")); // WHAT: the stamp before. WHY: it must move
    let sheets = server.post(&format!("/sets/{}/scale", set.id), json!({ "page": 0, "measure": a_calibration() })); // WHAT: the scale set, as the viewer sends it. WHY: the route under test
    assert!(sheets[0]["measure"].is_string(), "kept and handed back: {sheets}"); // WHAT: the scale is on the sheet. WHY: every seat reads it on open
    assert!(sheets[0]["scale"].is_null(), "the drawing's own scale words are left as they are"); // WHAT: the drawing names none. WHY: review L6: kept apart from the person's
    assert!(sheets[0]["measure_at"].is_u64(), "dated, so every seat takes it once"); // WHAT: when it was set. WHY: review M5
    assert_eq!(server.get(&format!("/sets/{}/sheets", set.id))[0]["measure"], sheets[0]["measure"], "read back by a second seat"); // WHAT: the same on another read. WHY: a second seat opens it so
    assert_ne!(before["stamp"], server.get(&format!("/projects/{id}/stamp"))["stamp"], "the takeoff changed"); // WHAT: the stamp moved. WHY: Fabwire is told to pull again
    let beam = every_markup(&server.get(&format!("/projects/{id}/markuplist"))).into_iter().find(|m| m["Subject"] == "W12x26").expect("the beam"); // WHAT: the beam, as Fabwire pulls it. WHY: measured with the sheet's scale now
    assert_eq!(beam["Hyperview"]["Scaled"], true, "measured with the office's scale"); // WHAT: scaled. WHY: the bug
    assert!((beam["Hyperview"]["LengthFt"].as_f64().unwrap() - 40.0).abs() < 0.01, "720 points at 1/4\" is 40 ft, as the written scale rounds it: {beam}"); // WHAT: the right feet. WHY: the number on screen
    let copy = server.post(&format!("/sets/{}/copy", set.id), json!({ "name": "S-525 — Takeoff" })); // WHAT: a takeoff copy, as "— Takeoff" sets are. WHY: p.25 was on one
    assert!(server.get(&format!("/sets/{}/sheets", copy["id"].as_str().unwrap()))[0]["measure"].is_string(), "a copy keeps the scale"); // WHAT: carried to the copy. WHY: a copy without its scales is worse than none
    let (code, said) = server.refused(&format!("/sets/{}/scale", set.id), json!({ "page": 0, "measure": "bm90IGEgbWVhc3VyZQ==" })); // WHAT: bytes that aren't a /Measure. WHY: refused, never kept
    assert_eq!(code, 400, "{said}"); // WHAT: refused. WHY: only a scale the takeoff can use is kept
    let (code, _) = server.refused(&format!("/sets/{}/scale", set.id), json!({ "page": 9, "measure": a_calibration() })); // WHAT: a sheet it hasn't got. WHY: refused
    assert_eq!(code, 400); // WHAT: refused. WHY: no such sheet
    let cleared = server.post(&format!("/sets/{}/scale", set.id), json!({ "page": 0, "measure": null })); // WHAT: cleared. WHY: a person took it off
    assert!(cleared[0]["measure"].is_null() && cleared[0]["measure_at"].is_u64(), "a clear is dated too, so other seats drop it: {cleared}"); // WHAT: a tombstone. WHY: review M5
    let beam = every_markup(&server.get(&format!("/projects/{id}/markuplist"))).into_iter().find(|m| m["Subject"] == "W12x26").expect("the beam"); // WHAT: the beam again. WHY: unscaled again
    assert_eq!(beam["Hyperview"]["Scaled"], false, "cleared, nothing is estimated"); // WHAT: unscaled. WHY: never guessed
}

/// A calibration written as the viewer sends it, with `conversion` feet a
/// point and `words`.
fn a_scale_of(conversion: f64, words: &str) -> String {
    use base64::Engine;
    let mut m = annot::measure::imperial(48.0, words, 16); // WHAT: a quarter-inch scale. WHY: then its number changed
    m.x[0].conversion = conversion; // WHAT: the number under test. WHY: as a program might send it
    let mut bytes = Vec::new();
    pdf::write::write_object(&pdf::Object::Dict(m.write()), &mut bytes); // WHAT: written as PDF. WHY: as the route takes it
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[test]
fn a_scale_that_cant_be_measured_with_is_refused_and_one_that_differs_from_its_sheet_is_said() {
    // Review M1, M2, L3 and L6 of 0.7.4.
    let server = start(); // WHAT: a server. WHY: over the wire
    let project = server.post("/projects", json!({ "number": "2657", "name": "Scales" })); // WHAT: a project. WHY: pulled whole
    let id = project["id"].as_str().unwrap(); // WHAT: its id. WHY: the routes take it
    let set = server.upload(id, "S-1.pdf", &a_drawing(3024, 2160, "s1"), false); // WHAT: a sheet. WHY: scaled below
    server.set_scale(&set.id); // WHAT: the drawing's own scale, 1/4" = 1'-0". WHY: as one read from its title block
    for (conversion, words, why) in [(0.0, "calibrated", "zero"), (-48.0 / 864.0, "calibrated", "below zero"), (1e12, "calibrated", "absurd"), (48.0 / 864.0, "1/8\" = 1'-0\"", "words that lie")] {
        let (code, said) = server.refused(&format!("/sets/{}/scale", set.id), json!({ "page": 0, "measure": a_scale_of(conversion, words) })); // WHAT: a scale that can't be trusted. WHY: refused
        assert_eq!(code, 400, "{why}: {said}"); // WHAT: refused. WHY: review M1
        assert!(said.contains("can't be measured with"), "{why}: {said}"); // WHAT: said why. WHY: plainly
    }

    let eighth = 96.0 / 864.0; // WHAT: 1/8" = 1'-0", feet a point. WHY: a different scale from the sheet's
    let mut bent = annot::Markup::new(annot::Subtype::Line); // WHAT: a beam measured at 1/8". WHY: differs from its sheet
    bent.set("IT", pdf::Object::name("LineDimension"));
    bent.set_subject("W8x10");
    bent.set_line([100.0, 100.0], [820.0, 100.0]);
    bent.set("Measure", pdf::Object::Dict(annot::measure::imperial(96.0, "1/8\" = 1'-0\"", 16).write()));
    let mut broken = annot::Markup::new(annot::Subtype::Line); // WHAT: a beam whose own scale is zero. WHY: can't be trusted
    broken.set("IT", pdf::Object::name("LineDimension"));
    broken.set_subject("W6x9");
    broken.set_line([100.0, 200.0], [820.0, 200.0]);
    let mut zero = annot::measure::imperial(48.0, "calibrated", 16);
    zero.x[0].conversion = 0.0;
    broken.set("Measure", pdf::Object::Dict(zero.write()));
    server.push(&set.id, &[encoded(bent), encoded(broken), a_beam(720.0, 1.0)]); // WHAT: the two, and a beam with no scale of its own. WHY: each judged
    let pull = every_markup(&server.get(&format!("/projects/{id}/markuplist"))); // WHAT: the pull. WHY: what Fabwire reads
    let of = |subject: &str| pull.iter().find(|m| m["Subject"] == subject).unwrap_or_else(|| panic!("{subject}")).clone(); // WHAT: one markup. WHY: checked below
    assert!(of("W8x10")["Hyperview"]["ScaleNote"].as_str().unwrap().starts_with("measured at a different scale than its sheet (1/8\" = 1'-0\"; the sheet is 1/4\" = 1'-0\")"), "{}", of("W8x10")); // WHAT: said. WHY: review M2
    assert!((of("W8x10")["Hyperview"]["LengthFt"].as_f64().unwrap() - 80.0).abs() < 0.01, "measured as drawn, at 1/8\""); // WHAT: its own scale. WHY: what the viewer measured
    assert!(of("W6x9")["Hyperview"]["ScaleNote"].as_str().unwrap().starts_with("its own scale can't be measured with"), "{}", of("W6x9")); // WHAT: said. WHY: review M1 on markups
    assert!((of("W6x9")["Hyperview"]["LengthFt"].as_f64().unwrap() - 40.0).abs() < 0.01, "measured by its sheet instead"); // WHAT: the sheet's scale. WHY: never a zero length
    assert!(of("W12x26")["Hyperview"]["ScaleNote"].is_null(), "nothing to say of a beam measured by its sheet"); // WHAT: no note. WHY: nothing differs

    server.post(&format!("/sets/{}/scale", set.id), json!({ "page": 0, "measure": a_scale_of(eighth, "calibrated, 1/8\" = 1'-0\"") })); // WHAT: a calibration over the drawing's scale. WHY: then cleared
    let back = server.post(&format!("/sets/{}/scale", set.id), json!({ "page": 0, "measure": null })); // WHAT: cleared. WHY: review L6
    assert_eq!(back[0]["scale"], "1/4\" = 1'-0\"", "the drawing's own scale is back: {back}"); // WHAT: its words kept. WHY: review L6
    let db = rusqlite::Connection::open(server.scratch.0.join("hyperview.sqlite")).unwrap(); // WHAT: the audit log. WHY: what it says
    let lines: Vec<String> = db.prepare("SELECT detail FROM audit WHERE action = ?1 ORDER BY rowid").unwrap()
        .query_map(params![hyperview_server::audit::action::SET_SCALE], |r| r.get(0)).unwrap().map(Result::unwrap).collect(); // WHAT: each scale line. WHY: checked
    assert!(lines[0].contains("calibrated, 1/8\" = 1'-0\", 1:96.00, ") && lines[0].contains("a point; before: the drawing's own (1/4\" = 1'-0\")"), "{lines:?}"); // WHAT: its number, conversion and the value before. WHY: review L3
    assert!(lines[1].starts_with("sheet 1: cleared; before: calibrated, 1/8\""), "{lines:?}"); // WHAT: the clear, and what it was. WHY: as above
}
