//! A test client for one company's server in Excalibur's cloud
//! (docs/CLOUD-HOSTING.md), doing what the View desktop does: the company's
//! administrator joins with the invitation made on the server, makes a job and
//! invites a second person, who joins on a second computer and sees the job; the
//! same person brings a new laptop in with an invitation and their own password;
//! a code nobody was given is refused.
//!
//! Run, with the code `excalibur-view-console --invite-admin` printed:
//!
//! ```text
//! cargo run -p hyperview-server --example cloud_join -- https://acme.view.excaliburct.com <code> owner@acme.com
//! ```
//!
//! The connection is checked by its certificate authority (the built-in list
//! and the system's, or `SSL_CERT_FILE` for a rehearsal's own authority) and
//! nothing is pinned: that is how a computer reaches a cloud server by its web
//! address. Each "computer" is a fresh device key made here and kept nowhere.

use std::sync::Arc; // WHAT: shared signers. WHY: a client holds its computer's key

use hub::device::{DeviceKey, Signer}; // WHAT: a computer's key. WHY: every request to the Office Server is signed by one

/// A new computer: a random device key, kept only in memory.
fn computer() -> Arc<Signer> {
    let secret: [u8; 32] = rand::random(); // WHAT: 32 random bytes. WHY: a key nobody else has
    Arc::new(Signer::new(DeviceKey::from_secret(&secret))) // WHAT: the signer. WHY: as the desktop makes one on first run
}

/// One line of the rehearsal's record, and whether it held.
fn said(ok: bool, what: &str, detail: &str, failed: &mut u32) {
    println!("{} {what}: {detail}", if ok { "OK  " } else { "FAIL" }); // WHAT: the line. WHY: the rehearsal is written down as it goes
    if !ok {
        *failed += 1; // WHAT: counted. WHY: the exit code says whether everything held
    }
}

/// A join from outside, carrying this computer's request to be let in, as the desktop sends it.
fn join(
    base: &str,
    key: &Arc<Signer>,
    code: &str,
    name: &str,
    email: &str,
    password: &str,
) -> Result<(hub::Client, hub::Session), hub::client::Trouble> {
    let mut client = hub::Client::new(base).with_device(key.clone()); // WHAT: a client for the web address, signing as this computer. WHY: as the desktop reaches a cloud server
    let ask = client.device_ask("view", name)?; // WHAT: this computer's request, signed for a server with no pin. WHY: §5 of docs/OFFICE-ENROLLMENT.md
    let session = client.join_with_device(
        &hub::Join {
            code: code.into(),
            name: name.into(),
            email: email.into(),
            password: password.into(),
        },
        &ask,
    )?; // WHAT: the join. WHY: an invitation is the way in from outside
    Ok((client, session))
}

#[allow(clippy::too_many_lines)] // WHAT: the rehearsal's steps in order. WHY: each leans on the one before, as at a real company
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect(); // nosemgrep: rust.lang.security.args.args -- WHAT: the address, the code and the administrator's email, typed by the person running it. WHY: its input, never a decision about which program this is
    let [base, code, admin_email] = args.as_slice() else {
        eprintln!("usage: cloud_join https://acme.view.excaliburct.com <administrator's invitation code> <their email>"); // WHAT: how to run it. WHY: plain words
        std::process::exit(2);
    };
    let admin_password = format!("girder-{:016x}", rand::random::<u64>()); // WHAT: the administrator's new password, made for this run. WHY: review: a password written in the source would be known to anybody who read it, on a real server too
    let dana_password = format!("camber-{:016x}", rand::random::<u64>()); // WHAT: the second person's, likewise. WHY: the same
    println!("the administrator's password for this run: {admin_password}"); // WHAT: said once, to whoever ran it. WHY: they may sign in with it afterwards
    let mut failed = 0; // WHAT: steps that didn't hold. WHY: the exit code

    match hub::Client::new(base).health() {
        Ok(h) => said(
            h.claimed && h.version.starts_with("0."),
            "the server answers over HTTPS",
            &format!("{} {} (claimed: {})", h.name, h.version, h.claimed),
            &mut failed,
        ),
        Err(e) => {
            said(
                false,
                "the server answers over HTTPS",
                &e.to_string(),
                &mut failed,
            );
            std::process::exit(1);
        }
    }

    let sams = computer(); // WHAT: the administrator's computer. WHY: the first in
    let Ok((admin, session)) = join(base, &sams, code, "Sam", admin_email, &admin_password)
        .inspect_err(|e| {
            said(
                false,
                "the administrator joins with the invitation made on the server",
                &e.to_string(),
                &mut failed,
            );
        })
    else {
        std::process::exit(1);
    };
    said(
        session.user.role == hub::Role::Admin,
        "the administrator joins with the invitation made on the server",
        &format!("{} as {:?}", session.user.email, session.user.role),
        &mut failed,
    );
    match admin.device_me() {
        Ok(me) => said(
            me.state == "approved" && me.admin,
            "their computer is the admin computer",
            &format!("{} admin={}", me.state, me.admin),
            &mut failed,
        ),
        Err(e) => said(
            false,
            "their computer is the admin computer",
            &e.to_string(),
            &mut failed,
        ),
    }
    match admin.create_project("2661", "Rehearsal Job") {
        Ok(p) => said(true, "the administrator makes a job", &p.name, &mut failed),
        Err(e) => said(
            false,
            "the administrator makes a job",
            &e.to_string(),
            &mut failed,
        ),
    }

    let dana_email = "dana@rehearsal.test"; // WHAT: the second person. WHY: invited by the administrator
    let invited = admin.invite(dana_email, "Dana", "estimator", None); // WHAT: Dana's invitation, a week. WHY: per person
    let dana_code = match &invited {
        Ok(i) => {
            said(
                !i.code.is_empty(),
                "the administrator invites Dana",
                &format!(
                    "{} as {}, runs out {}",
                    i.email,
                    i.role,
                    &i.expires[..10.min(i.expires.len())]
                ),
                &mut failed,
            );
            i.code.clone()
        }
        Err(e) => {
            said(
                false,
                "the administrator invites Dana",
                &e.to_string(),
                &mut failed,
            );
            String::new()
        }
    };
    let danas = computer(); // WHAT: Dana's computer. WHY: a second machine
    match join(base, &danas, &dana_code, "Dana", dana_email, &dana_password) {
        Ok((dana, s)) => {
            said(
                s.user.role == hub::Role::Estimator,
                "Dana joins with her invitation on her computer",
                &format!("as {:?}", s.user.role),
                &mut failed,
            );
            match dana.projects() {
                Ok(list) => said(
                    list.iter().any(|p| p.name == "Rehearsal Job"),
                    "Dana sees the job",
                    &list
                        .iter()
                        .map(|p| p.name.clone())
                        .collect::<Vec<_>>()
                        .join(", "),
                    &mut failed,
                ),
                Err(e) => said(false, "Dana sees the job", &e.to_string(), &mut failed),
            }
        }
        Err(e) => said(
            false,
            "Dana joins with her invitation on her computer",
            &e.to_string(),
            &mut failed,
        ),
    }
    match join(
        base,
        &computer(),
        &dana_code,
        "Dana",
        dana_email,
        &dana_password,
    ) {
        Err(hub::client::Trouble::Refused(p)) => said(
            p.error == "wrong_code",
            "the same invitation a second time is refused",
            &p.error,
            &mut failed,
        ),
        other => said(
            false,
            "the same invitation a second time is refused",
            &format!("{:?}", other.map(|(_, s)| s.user.email)),
            &mut failed,
        ),
    }

    let laptop_code = admin
        .invite(dana_email, "Dana", "viewer", None)
        .map(|i| i.code)
        .unwrap_or_default(); // WHAT: an invitation for Dana's new laptop. WHY: in the cloud a computer can't ask from an office network
    let laptop = computer(); // WHAT: the new laptop. WHY: below
    match join(
        base,
        &laptop,
        &laptop_code,
        "Dana",
        dana_email,
        "not-her-password-at-all",
    ) {
        Err(hub::client::Trouble::Refused(p)) => said(
            p.error == "unauthorised",
            "the laptop's invitation without her password is refused",
            &p.error,
            &mut failed,
        ),
        other => said(
            false,
            "the laptop's invitation without her password is refused",
            &format!("{:?}", other.map(|(_, s)| s.user.email)),
            &mut failed,
        ),
    }
    match join(
        base,
        &laptop,
        &laptop_code,
        "Dana",
        dana_email,
        &dana_password,
    ) {
        Ok((client, s)) => {
            said(
                s.user.role == hub::Role::Estimator,
                "with her password it brings the laptop in, her role unchanged",
                &format!("as {:?}", s.user.role),
                &mut failed,
            );
            match client.device_me() {
                Ok(me) => said(
                    me.state == "approved" && !me.admin,
                    "the laptop is approved as an ordinary computer",
                    &format!("{} admin={}", me.state, me.admin),
                    &mut failed,
                ),
                Err(e) => said(
                    false,
                    "the laptop is approved as an ordinary computer",
                    &e.to_string(),
                    &mut failed,
                ),
            }
        }
        Err(e) => said(
            false,
            "with her password it brings the laptop in, her role unchanged",
            &e.to_string(),
            &mut failed,
        ),
    }

    match join(
        base,
        &computer(),
        "beam-brace-camber-deck-flange-0000",
        "Mallory",
        "mallory@rehearsal.test",
        &dana_password,
    ) {
        Err(hub::client::Trouble::Refused(p)) => said(
            p.error == "not_joining" || p.error == "wrong_code",
            "a code nobody was given is refused",
            &p.error,
            &mut failed,
        ),
        other => said(
            false,
            "a code nobody was given is refused",
            &format!("{:?}", other.map(|(_, s)| s.user.email)),
            &mut failed,
        ),
    }
    match admin.invites() {
        Ok(list) => said(
            list.is_empty(),
            "no invitation is left waiting",
            &format!("{} waiting", list.len()),
            &mut failed,
        ),
        Err(e) => said(
            false,
            "no invitation is left waiting",
            &e.to_string(),
            &mut failed,
        ),
    }

    println!(
        "{}",
        if failed == 0 {
            "ALL HELD"
        } else {
            "SOMETHING DID NOT HOLD"
        }
    ); // WHAT: the verdict. WHY: read at a glance
    std::process::exit(i32::from(failed != 0)); // WHAT: 0 when everything held. WHY: a script can tell
}
