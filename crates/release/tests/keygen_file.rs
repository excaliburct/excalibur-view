//! WHAT: `hyperview-release keygen` run for real in a scratch folder: the key file is made owner-only, a second keygen
//! never writes over it, and a link planted at the key's name is refused with its target untouched.
//! WHY: the signing key is the one secret that decides what every office runs; it must never be readable by others,
//! overwritten, or written through a link somebody else put there (review, 2026-11-30).

use std::path::{Path, PathBuf};
use std::process::Command;

const KEY: &str = "hyperview-signing.key"; // WHAT: the file keygen makes. WHY: its fixed name in the current folder

// WHAT: a fresh, empty folder for one test under Cargo's own scratch space. WHY: each test runs keygen where nothing else is
fn folder(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("keygen-file")
        .join(name); // WHAT: this test's folder. WHY: never the source tree
    let _ = std::fs::remove_dir_all(&dir); // WHAT: last run's leftovers cleared. WHY: keygen refuses a key already there
    std::fs::create_dir_all(&dir).expect("a scratch folder"); // WHAT: made. WHY: keygen writes into it
    dir
}

// WHAT: keygen run in `dir`; whether it succeeded, and everything it said. WHY: the real program, as the publisher runs it
fn keygen(dir: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_hyperview-release"))
        .arg("keygen")
        .arg("test-key")
        .current_dir(dir)
        .output()
        .expect("keygen runs"); // WHAT: run. WHY: as above
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr),
    ) // WHAT: its result and words. WHY: checked below
}

#[test]
fn a_new_key_file_is_its_owners_alone_and_holds_the_name_and_a_32_byte_key() {
    let dir = folder("new"); // WHAT: an empty folder. WHY: a first keygen
    let (ok, said) = keygen(&dir); // WHAT: run. WHY: as above
    assert!(ok, "{said}"); // WHAT: it worked. WHY: as above
    let text = std::fs::read_to_string(dir.join(KEY)).expect("the key file"); // WHAT: what it wrote. WHY: checked
    let mut lines = text.lines(); // WHAT: its lines. WHY: name, then key
    assert_eq!(lines.next(), Some("test-key")); // WHAT: the name first. WHY: a release says which key signed it
    let secret = lines.next().expect("a key line"); // WHAT: the key. WHY: 32 bytes in hex
    assert!(
        secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit()),
        "not a 32-byte key"
    ); // WHAT: 64 hex digits. WHY: an Ed25519 key; never printed here
    assert!(!said.contains(secret), "the secret must never be printed"); // WHAT: not in what keygen said. WHY: it would end up in a terminal history
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(KEY))
            .expect("its details")
            .permissions()
            .mode()
            & 0o777; // WHAT: its permissions. WHY: owner-only
        assert_eq!(
            mode & 0o077,
            0,
            "group or others can reach the key: {mode:o}"
        ); // WHAT: nobody but the owner. WHY: as the file says
    }
}

#[test]
fn a_second_keygen_never_writes_over_the_first_key() {
    let dir = folder("twice"); // WHAT: an empty folder. WHY: two keygens in it
    assert!(keygen(&dir).0); // WHAT: the first key. WHY: made
    let first = std::fs::read(dir.join(KEY)).expect("the first key"); // WHAT: its bytes. WHY: compared after
    let (ok, said) = keygen(&dir); // WHAT: again. WHY: must refuse
    assert!(!ok, "a second keygen overwrote the key"); // WHAT: refused. WHY: every release the old key signed would be stranded
    assert!(said.contains("already exists"), "{said}"); // WHAT: said why. WHY: plain words
    assert_eq!(std::fs::read(dir.join(KEY)).expect("the key"), first); // WHAT: the first key untouched. WHY: as above
}

#[cfg(unix)]
#[test]
fn a_link_planted_at_the_keys_name_is_refused_and_its_target_left_alone() {
    let dir = folder("link"); // WHAT: an empty folder. WHY: a planted link in it
    let target = dir.join("somewhere-else.txt"); // WHAT: where the link points. WHY: a file somebody wants the key written into
    std::fs::write(&target, "untouched").expect("the target"); // WHAT: its contents. WHY: checked after
    std::os::unix::fs::symlink(&target, dir.join(KEY)).expect("the planted link"); // WHAT: a link at the key's name. WHY: the attack
    let (ok, said) = keygen(&dir); // WHAT: run. WHY: must refuse
    assert!(!ok, "keygen wrote through a planted link: {said}"); // WHAT: refused. WHY: the key would land wherever the link points
    assert_eq!(
        std::fs::read_to_string(&target).expect("the target"),
        "untouched"
    ); // WHAT: the target unchanged. WHY: as above
}
