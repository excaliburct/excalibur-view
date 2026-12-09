#!/usr/bin/env bash
# WHAT: proves the newest off-site backup comes back: asks for the backup key's private half (typed in hidden, or piped in), keeps it
#       only in memory-backed /run for the few minutes this takes, and runs the server's own restore drill (crate::offsite) as the
#       server's account: the newest catalog fetched from B2 and opened, the counts, every file's fingerprint and one real drawing
#       checked. Then the key and everything restored are deleted. Changes nothing live. "--full" fetches every file.
#       Installed as /usr/local/sbin/excalibur-view-restore-test.
# WHY: docs/CLOUD-HOSTING.md; a backup that was never restored isn't known to work, and the key that opens every backup never stays
#      on the machine the backups are meant to survive
set -euo pipefail  # WHAT: stop at the first error. WHY: a failed test must fail loudly

if [[ "$(id -u)" -ne 0 ]]; then echo "Run it with sudo." >&2; exit 2; fi  # WHAT: root needed. WHY: it makes a private place for the key
full=()  # WHAT: the drill's --full, when asked for. WHY: every file fetched instead of a sample
if [[ "${1:-}" == "--full" ]]; then full=(--full); fi  # WHAT: asked for. WHY: see above
keydir="$(mktemp -d /run/excalibur-view-drill.XXXXXX)"  # WHAT: a fresh folder in memory, never on disk. WHY: the private key and the key the drill opens from it go here
scratch="/var/lib/excalibur-view/drill-$(date -u +%Y%m%d%H%M%S)"  # WHAT: where the backup is put back, a folder that doesn't exist yet. WHY: the drill makes it, open to the server's account only
trap 'setpriv --reuid=hyperview --regid=hyperview --clear-groups --no-new-privs -- rm -rf -- "$scratch" "$keydir/key.txt"; rm -rf -- "$keydir"' EXIT  # WHAT: the restored copy and the key removed however this ends, by the server's account inside its own folders. WHY: no key and no stray copy of the company's data left behind, and root never deletes inside a folder another account can change
chown hyperview:hyperview "$keydir" && chmod 0700 "$keydir"  # WHAT: the server's account's alone. WHY: the drill runs as it and writes the opened key beside the file
key=""  # WHAT: the key as typed. WHY: set below
read -r -s -p "The backup key's private line (AGE-SECRET-KEY-1...): " key || [[ -n "$key" ]] || { echo "Nothing was typed in." >&2; exit 2; }; echo >&2  # WHAT: typed in hidden, or piped in (a last line without a line break still counts). WHY: never shown, never on a command line
if [[ ! "$key" =~ ^AGE-SECRET-KEY-1[0-9A-Z]{58}$ ]]; then echo "That isn't an age private key line. Nothing was tested." >&2; exit 2; fi  # WHAT: the shape of one. WHY: a typo is said at once
# shellcheck disable=SC2016  # WHAT: $1 is the inner shell's own argument, in single quotes on purpose. WHY: the path is passed as an argument, never pasted into a command
printf '%s\n' "$key" | setpriv --reuid=hyperview --regid=hyperview --clear-groups --no-new-privs -- sh -c 'umask 077; cat > "$1"' sh "$keydir/key.txt"  # WHAT: written as the server's account, 0600, in memory. WHY: the drill reads it as that account
unset key  # WHAT: forgotten here. WHY: only the in-memory file holds it, until the end of this run
/usr/local/sbin/excalibur-view-console --offsite-drill --identity "$keydir/key.txt" --scratch "$scratch" "${full[@]}"  # WHAT: the drill. WHY: its last line says RESTORE DRILL PASSED, or what failed
