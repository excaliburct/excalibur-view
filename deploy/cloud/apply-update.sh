#!/usr/bin/env bash
# WHAT: puts a new Excalibur View server release in as root, one way at a time (a lock):
#       1. With no arguments, run by excalibur-view-apply.service when excalibur-view-apply.path sees
#          /var/lib/excalibur-view/data/server-update/apply.request: the update the server checked and staged. The staged files are
#          copied as the hyperview user (never read as root), the request and staged files are removed, then the signature is
#          checked again here with openssl against root's own copy of the release key (/etc/excalibur-view/release-public-key.txt),
#          and the platform, size, SHA-256 and version (strictly newer than the one running, and than any version rolled back) are
#          read only from the signed message.
#       2. "--publish", run by deploy/cloud/publish.sh through sudo: a signed release deploy copied to /opt/excalibur-view-upload/server
#          (program, release.msg, release.sig), read as the deploy user and checked exactly as an update is, and, like an update,
#          strictly newer than the running release and than any version rolled back. This is how the first release goes on.
#          "--publish --downgrade" takes an older signed release on purpose; it is root's alone (lock-deploy.sh never allows it).
#       3. "--rollback", root's alone: back to "previous", only within 48 hours of the switch it undoes; the version left is then
#          refused (the floor in /var/lib/excalibur-view-update/refused) until a newer one is signed.
#       4. "--watch", run every 5 minutes by excalibur-view-apply-watch.timer: writes whether excalibur-view-apply.path is watching
#          (and starts it again when it isn't) to /var/lib/excalibur-view-update/watch.json for the server's report to Fleet.
#       5. "--tools", run by setup.sh: the off-site backup's age and rclone copied from the system's (as the hyperview user).
#       Every release is made in /opt/excalibur-view-incoming (root's alone): written, checked and given its VERSION file there, and
#       only then moved whole into /opt/excalibur-view/releases (root's). "current" is switched to it, the one before is kept as
#       "previous", the service restarts, and /api/version must say the new version within 60 seconds, or "current" goes back.
#       While it works, root's busy marker (/var/lib/excalibur-view-update/busy) tells the server to stage nothing new. The outcome
#       is written to /var/lib/excalibur-view-update/last.json. Installed as /usr/local/sbin/excalibur-view-apply-update.
# WHY: docs/CLOUD-HOSTING.md, "Updates"; the server never puts in a program itself and never runs one root hasn't checked: it can
#      only ask. Root trusts nothing the server wrote but what the release key signed, and never writes in a folder another user can
#      change (no link or rename there can redirect it). Modelled on Roundtable's deploy/apply-update.sh
set -Eeuo pipefail  # WHAT: stop at the first error, inside functions too (E keeps the ERR trap there). WHY: a half-done install must never look done
umask 022  # WHAT: release files readable by the service. WHY: it runs as hyperview, not root

home=/var/lib/excalibur-view  # WHAT: the service's own folder. WHY: everything it writes is here
stage="$home/data/server-update"  # WHAT: where the server stages an update (crate::cloud::STAGE). WHY: its own folder
state=/var/lib/excalibur-view-update  # WHAT: root's folder for the outcome, busy marker, floor and watch state, readable by all. WHY: the server reads it, never writes it
base=/opt/excalibur-view  # WHAT: releases, "current" and "previous", all root's. WHY: only root changes what runs
incoming=/opt/excalibur-view-incoming  # WHAT: root's private folder (0700) where each release is made. WHY: on the same disk as $base, so the last move is one rename
upload=/opt/excalibur-view-upload/server  # WHAT: where deploy/cloud/publish.sh copies a signed release, owned by deploy. WHY: read only as deploy, never written by root
lockdir=/run/excalibur-view-apply  # WHAT: root's own folder (0700) for the lock, made fresh each boot. WHY: a lock anyone could open could be held by another user and stop every install
keyfile=/etc/excalibur-view/release-public-key.txt  # WHAT: the release keys' public halves, installed by setup.sh. WHY: checked here with root's own copy
work_tools="$home/offsite/bin"  # WHAT: the off-site backup's own copies of age and rclone. WHY: the server runs only these (crate::offsite)
platform=linux-x64-server  # WHAT: the one platform this machine runs. WHY: hub::feed::SERVER_PLATFORM on Linux; signed, so another program's signature never passes
most=268435456  # WHAT: the largest program taken, 256 MiB. WHY: the server's own build is about 60 MB; anything far bigger is not it
window=172800  # WHAT: 48 hours in seconds. WHY: a rollback undoes only a recent update; after that a newer signed build is the way forward
work="$(mktemp -d)"  # WHAT: root's private scratch folder. WHY: everything is checked in a place the server can't touch
handled=0  # WHAT: 1 once this run took a request. WHY: only then are the server's files removed at the end
busy_set=0  # WHAT: 1 once this run wrote the busy marker. WHY: only the run that wrote it removes it

# WHAT: runs a command as the hyperview user with no extra rights, never holding root's lock, for a minute at most. WHY: reading and
#       removing the server's files as root could be tricked by a link; review L1: with the lock's descriptor (9) handed down, a
#       command the server's account controls (reading a pipe it planted) could hold root's lock for good
as_view() { timeout 60 setpriv --reuid=hyperview --regid=hyperview --clear-groups --no-new-privs -- "$@" 9>&-; }

# WHAT: runs a command as the deploy user the same way. WHY: the same for the release publish.sh copied
as_deploy() { timeout 60 setpriv --reuid=deploy --regid=deploy --clear-groups --no-new-privs -- "$@" 9>&-; }

# WHAT: writes file $1 in root's state folder whole, with the text $2 (written aside, then moved in). WHY: the server reads these; never half written
put() {
  local tmp  # WHAT: the file written aside. WHY: see above
  tmp="$(mktemp "$state/.put.XXXXXX")"  # WHAT: a new file in root's folder. WHY: never written through anything else
  printf '%s\n' "$2" > "$tmp"  # WHAT: the text. WHY: see above
  chmod 0644 "$tmp" && mv -f "$tmp" "$state/$1"  # WHAT: readable, then in place. WHY: see above
  sync  # WHAT: on the disk now. WHY: the rehearsal's power cut: a floor or an outcome only in memory is lost with the power
}

# WHAT: writes the outcome as one JSON line. WHY: the server's report to Fleet reads it (crate::cloud::report)
outcome() {
  local action="$1" version="$2" ok="$3" message="$4"  # WHAT: what was done, the version, whether it worked, plain words. WHY: see above
  put last.json "$(printf '{"at":"%s","action":"%s","version":"%s","ok":%s,"message":"%s"}' "$(date -u +%Y-%m-%dT%H:%MZ)" "$action" "$version" "$ok" "$message")"  # WHAT: the line. WHY: every value here is a fixed word or a checked version
  echo "$action $version: $message"  # WHAT: the same in the journal. WHY: journalctl -u excalibur-view-apply shows it
}

# WHAT: removes the server's request and staged copies as the hyperview user; if the request is still there, waits 30 seconds.
# WHY: the path unit starts this again while a request exists, so one that can't be removed must not make a busy loop
drop_requests() {
  as_view rm -rf -- "$stage/apply.request" "$stage/release.msg" "$stage/release.sig" "$stage/program" || true  # WHAT: all of them. WHY: see above
  if as_view test -e "$stage/apply.request"; then sleep 30; fi  # WHAT: still there. WHY: see above
}

# WHAT: whether version $1 is strictly newer than $2 (both MAJOR.MINOR.PATCH). WHY: an old signed build can't walk the server back
newer() {
  local a b i  # WHAT: the two versions' parts. WHY: compared as numbers
  IFS=. read -r -a a <<< "$1"; IFS=. read -r -a b <<< "$2"  # WHAT: split on dots. WHY: see above
  for i in 0 1 2; do
    if (( 10#${a[i]} > 10#${b[i]} )); then return 0; fi  # WHAT: bigger at this part. WHY: newer
    if (( 10#${a[i]} < 10#${b[i]} )); then return 1; fi  # WHAT: smaller. WHY: older
  done
  return 1  # WHAT: the same version. WHY: not newer
}

# WHAT: whether $1 is a plain MAJOR.MINOR.PATCH version. WHY: every version written or compared is checked first
is_version() { [[ "$1" =~ ^(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})$ ]]; }

# WHAT: points link $1 at folder $2 in one step (any scratch left first removed). WHY: "current" is never missing, even for a moment; its folder is root's
point() { rm -rf -- "$1.new" && ln -sfn "$2" "$1.new" && mv -T "$1.new" "$1" && sync; }  # WHAT: and on the disk before anything else happens. WHY: the rehearsal pulled the power seconds after a switch and the machine came back on the release before

# WHAT: restarts the service and waits up to 60 seconds for /api/version to answer (with version $1, when given). WHY: running is proven, not assumed
healthy() {
  local want="$1" i got  # WHAT: the version wanted ("" for any), a counter, the answer. WHY: see above
  systemctl reset-failed excalibur-view.service >/dev/null 2>&1 || true  # WHAT: systemd's failed state and restart count cleared. WHY: a going-back must not be refused as "started too often"
  systemctl restart excalibur-view.service || return 1  # WHAT: the switch takes effect. WHY: see above
  for i in $(seq 1 60); do
    got="$(curl -fsS --max-time 3 -H 'X-Forwarded-For: 127.0.0.1' -H 'X-Forwarded-Proto: https' http://127.0.0.1:8714/api/version 2>/dev/null || true)"  # WHAT: the server's own answer, asked as the web front asks. WHY: in the cloud it answers only what the front passes on
    if [[ -n "$got" && ( -z "$want" || "$got" == *"\"version\":\"$want\""* ) ]]; then return 0; fi  # WHAT: up, on the right version. WHY: see above
    sleep 1  # WHAT: a second between tries. WHY: starting takes a few
  done
  return 1  # WHAT: never answered right. WHY: the caller goes back
}

# WHAT: the version a release folder holds (its VERSION file, a plain file only, read briefly), or 0.0.0 when it has none. WHY: a link or a pipe left in an old release is never followed or waited on
version_of() {
  local v=""  # WHAT: the file's text. WHY: checked before use
  if [[ -f "$1/VERSION" && ! -L "$1/VERSION" ]]; then v="$(timeout 5 head -c 32 "$1/VERSION" 2>/dev/null || true)"; fi  # WHAT: a plain file. WHY: see above
  v="${v//[$'\n\r ']/}"  # WHAT: no line break or spaces. WHY: compared as text
  if is_version "$v"; then echo "$v"; else echo 0.0.0; fi  # WHAT: a real version or the oldest. WHY: see above
}

# WHAT: the version last rolled back from (the floor), or nothing when there is none. WHY: a refused version never goes in again
floor() {
  local v=""  # WHAT: the file's text. WHY: checked before use
  if [[ -f "$state/refused" ]]; then v="$(head -c 32 "$state/refused" | tr -d '\n\r ')"; fi  # WHAT: root's own file. WHY: see above
  if is_version "$v"; then echo "$v"; fi  # WHAT: only a real version. WHY: see above
}

# WHAT: removes old releases, keeping the newest 5 and always "current" and "previous". WHY: old builds don't fill the disk, and going back always works
prune() {
  local keep_cur keep_prev d  # WHAT: the two kept folders, and each folder. WHY: see above
  keep_cur="$(readlink -e "$base/current" || true)"; keep_prev="$(readlink -e "$base/previous" || true)"  # WHAT: the two kept. WHY: see above
  while IFS= read -r d; do
    if [[ "$d" != "$keep_cur" && "$d" != "$keep_prev" ]]; then rm -rf -- "$d"; fi  # WHAT: removed, unless kept. WHY: see above
  done < <(find "$base/releases" -mindepth 1 -maxdepth 1 -type d -printf '%T@ %p\n' | sort -rn | tail -n +6 | cut -d' ' -f2-)  # WHAT: all but the newest 5, newest first. WHY: see above
}

# WHAT: checks the release copied into $work (program, msg, sig.b64) against the release key and its own signed message, and sets
#       $signed to the signed version. Refuses (with the outcome written as action $1, and the script stopped) anything that isn't
#       exactly a signed Linux server build.
# WHY: the one check every way in shares; nothing the server or deploy said is believed but the signed bytes. Not run in $( ), so
#      its refusal stops the script itself
signed=""  # WHAT: the version checked() found signed. WHY: read by its caller
checked() {
  local act="$1" key hex sig_ok=0 v size digest i  # WHAT: the action, each key line, its hex, whether one verified, and the signed values. WHY: see above
  if ! base64 -d "$work/sig.b64" > "$work/sig" 2>/dev/null || [[ "$(stat -c %s "$work/sig")" != 64 ]]; then outcome "$act" "" false "The signature isn't readable. Nothing was changed."; exit 1; fi  # WHAT: 64 bytes of signature. WHY: Ed25519
  while read -r key hex; do
    if [[ -z "$key" || "$key" == \#* ]]; then continue; fi  # WHAT: blank lines and notes skipped. WHY: the file explains itself
    if [[ ! "$hex" =~ ^[0-9a-f]{64}$ ]]; then continue; fi  # WHAT: only a real public key. WHY: a damaged line can only make root refuse more
    { printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; for ((i = 0; i < 64; i += 2)); do printf '%b' "\\x${hex:i:2}"; done; } > "$work/key.der"  # WHAT: the raw key, byte by byte, after the DER header for an Ed25519 public key. WHY: openssl reads keys that way
    if openssl pkeyutl -verify -pubin -inkey "$work/key.der" -keyform DER -rawin -in "$work/msg" -sigfile "$work/sig" >/dev/null 2>&1; then sig_ok=1; break; fi  # WHAT: verified by this key. WHY: the server's own check is not trusted
  done < "$keyfile"
  if (( ! sig_ok )); then outcome "$act" "" false "It isn't signed by the release key. Nothing was changed."; exit 1; fi  # WHAT: refused. WHY: only what the release key signed runs here
  mapfile -t line < "$work/msg"  # WHAT: the signed message, one field a line. WHY: every value below comes only from signed bytes
  v="${line[1]#version=}"; size="${line[4]#bytes=}"; digest="${line[5]#digest=}"  # WHAT: the version, size and fingerprint. WHY: see above
  if [[ "${#line[@]}" != 7 || "${line[0]}" != "hyperview-release-v1" || "${line[1]}" != "version=$v" || ! "${line[2]}" =~ ^channel=(stable|preview)$ \
     || "${line[3]}" != "platform=$platform" || "${line[4]}" != "bytes=$size" || "${line[5]}" != "digest=$digest" || ! "${line[6]}" =~ ^minimum_api_version=[0-9]{1,9}$ \
     || ! "$v" =~ ^(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})$ || ! "$size" =~ ^[1-9][0-9]{0,9}$ || ! "$digest" =~ ^[0-9a-f]{64}$ ]]; then
    outcome "$act" "" false "The signed message isn't an Excalibur View Linux server release. Nothing was changed."; exit 1  # WHAT: the exact form Release::signing_payload writes. WHY: anything else is refused
  fi
  if (( size > most )) || [[ "$(stat -c %s "$work/program")" != "$size" ]]; then outcome "$act" "$v" false "The program isn't the size signed. Nothing was changed."; exit 1; fi  # WHAT: exactly the size. WHY: signed
  if [[ "$(sha256sum "$work/program" | cut -d' ' -f1)" != "$digest" ]]; then outcome "$act" "$v" false "The program isn't the file signed. Nothing was changed."; exit 1; fi  # WHAT: the fingerprint. WHY: signed
  signed="$v"  # WHAT: the signed version. WHY: the caller decides whether it may go in
}

# WHAT: makes release folder $incoming/v$1 from the checked program, runnable, root's, with a new VERSION file, then moves it whole into
#       $base/releases/v$1, replacing a folder of that name left by a failed try. WHY: all of it in root's private folder; one rename last
finish() {
  local tmp="$incoming/v$1" dest="$base/releases/v$1"  # WHAT: where it is made, and where it goes. WHY: see above
  rm -rf -- "$tmp" && mkdir -m 0755 "$tmp"  # WHAT: an empty folder in root's private place. WHY: a failed earlier try is cleared
  install -m 0755 -o root -g root "$work/program" "$tmp/hyperview-server"  # WHAT: the program, runnable, root's, no set-user bits. WHY: neither the service nor deploy can change what runs
  printf '%s\n' "$1" > "$tmp/VERSION"  # WHAT: the version. WHY: the next update compares with it
  chown -hR root:root "$tmp"  # WHAT: root's, every file. WHY: see above
  rm -rf -- "$dest"  # WHAT: a folder of this name from a failed earlier try. WHY: never "current" (the caller checks)
  mv -T "$tmp" "$dest"  # WHAT: the release in place, whole. WHY: never half there
}

# WHAT: the off-site backup's age and rclone copied from the system's packages into the work folder's bin, as the hyperview user, each only
#       when it differs. WHY: the server runs only its own copies (crate::offsite), and they take the system's security fixes at each update
tools() {
  local t  # WHAT: each tool. WHY: two of them
  as_view mkdir -p "$work_tools"  # WHAT: the folder, the service's own. WHY: root never writes in it
  for t in age rclone; do
    if [[ -x "/usr/bin/$t" ]] && ! as_view cmp -s "/usr/bin/$t" "$work_tools/$t"; then  # WHAT: the system's copy differs from the backup's. WHY: copied only then
      as_view cp -- "/usr/bin/$t" "$work_tools/$t.new" && as_view chmod 0755 "$work_tools/$t.new" && as_view mv -f -- "$work_tools/$t.new" "$work_tools/$t"  # WHAT: copied, then put in place by renaming. WHY: never half a program
    fi
  done
}

# WHAT: switches to release $1 (version $2, kind $3), proves it, and keeps the one before as "previous"; if it doesn't answer, goes back.
# WHY: the same last steps for updates and for releases from publish.sh
switch() {
  local dest="$1" v="$2" act="$3" cur was_prev  # WHAT: the release, its version, the kind, the running one and the one kept. WHY: see below
  cur="$(readlink -e "$base/current" || true)"  # WHAT: the running release's folder. WHY: kept as "previous"
  was_prev="$(readlink -e "$base/previous" || true)"  # WHAT: the release kept before. WHY: put back if this fails
  point "$base/current" "$dest"  # WHAT: switched. WHY: the service runs "current"
  if [[ -n "$cur" ]]; then point "$base/previous" "$cur"; fi  # WHAT: the replaced release kept. WHY: rollback
  if healthy "$v"; then
    put switched-at "$(date -u +%s)"  # WHAT: when this switch happened. WHY: a rollback is allowed only within 48 hours of it
    prune || true  # WHAT: old releases cleared. WHY: see prune
    tools || true  # WHAT: the backup's tools brought up to date. WHY: see tools
    outcome "$act" "$v" true "Version $v is running."  # WHAT: done. WHY: Fleet's report shows it
    return 0
  fi
  if [[ -n "$cur" ]]; then point "$base/current" "$cur"; healthy "" || true; fi  # WHAT: back to the release before. WHY: a bad build never stays
  if [[ -n "$was_prev" ]]; then point "$base/previous" "$was_prev"; else rm -f "$base/previous"; fi  # WHAT: the kept release as it was. WHY: a failed update leaves rollback as it found it
  rm -rf -- "$dest"  # WHAT: the failed build removed. WHY: disk; it can be sent again once fixed
  outcome "$act" "$v" false "Version $v didn't start, so the server went back to $(version_of "${cur:-/nonexistent}")."  # WHAT: said plainly. WHY: see above
  exit 1
}

# WHAT: an update the server staged: copy as hyperview, drop the request, check, make, switch, prove, or go back. WHY: see the top of this file
apply() {
  local v cur low  # WHAT: the signed version, the running release, the floor. WHY: see below
  action=update  # WHAT: what an unexpected failure is reported as. WHY: see on_error
  as_view head -c 4096 "$stage/release.msg" > "$work/msg"  # WHAT: the signed message, read as the server's user, at most 4 KB. WHY: never more than a message
  as_view head -c 200 "$stage/release.sig" > "$work/sig.b64"  # WHAT: the signature, base64. WHY: the same
  as_view head -c $((most + 1)) "$stage/program" > "$work/program"  # WHAT: the program, at most one byte over the bound. WHY: an over-size file is caught by checked
  drop_requests  # WHAT: the request and staged files removed, now that root has its own copies. WHY: the path unit doesn't start this again, and the disk is freed
  checked update; v="$signed"  # WHAT: the signed version, or the script stops with its outcome. WHY: see checked
  cur="$(readlink -e "$base/current" || true)"  # WHAT: the running release's folder. WHY: an update must be newer
  if [[ -n "$cur" ]] && ! newer "$v" "$(version_of "$cur")"; then outcome update "$v" false "Version $v isn't newer than the version running. Nothing was changed."; exit 1; fi  # WHAT: strictly newer. WHY: never walked back
  low="$(floor)"  # WHAT: the version last rolled back from. WHY: see floor
  if [[ -n "$low" ]] && ! newer "$v" "$low"; then outcome update "$v" false "Version $low was rolled back on this server, so only a newer version goes in. Nothing was changed."; exit 1; fi  # WHAT: above the floor. WHY: a rolled-back build doesn't come back
  if [[ "$base/releases/v$v" == "$cur" ]]; then outcome update "$v" false "Version $v is already running."; exit 1; fi  # WHAT: never over the running release. WHY: see above
  finish "$v"  # WHAT: made and moved in. WHY: see finish
  switch "$base/releases/v$v" "$v" update  # WHAT: switched and proven, or gone back. WHY: see switch
}

# WHAT: a signed release from deploy/cloud/publish.sh, read out of deploy's upload folder as deploy, checked as an update is, made in
#       root's private folder and switched to: newer than the running release and the floor, unless root asked for an older one on
#       purpose ($1 = --downgrade). WHY: the first release goes on this way, and nothing unsigned ever runs here; review M2: a stolen
#       deploy key can't put an old signed build back
publish() {
  local v cur low downgrade="${1:-}"  # WHAT: the signed version, the running release, the floor, and whether root chose an older one. WHY: see below
  action=publish  # WHAT: what an unexpected failure is reported as. WHY: see on_error
  as_deploy head -c 4096 "$upload/release.msg" > "$work/msg"  # WHAT: the signed message, read as deploy. WHY: root never reads through deploy's links
  as_deploy head -c 200 "$upload/release.sig" > "$work/sig.b64"  # WHAT: the signature. WHY: the same
  as_deploy head -c $((most + 1)) "$upload/program" > "$work/program"  # WHAT: the program. WHY: the same
  checked publish; v="$signed"  # WHAT: the signed version, or the script stops with its outcome. WHY: see checked
  cur="$(readlink -e "$base/current" || true)"  # WHAT: the running release's folder. WHY: never replaced while it runs
  if [[ "$base/releases/v$v" == "$cur" ]]; then outcome publish "$v" false "Version $v is already running."; exit 1; fi  # WHAT: the same release again. WHY: see above
  if [[ "$downgrade" != --downgrade ]]; then
    if [[ -n "$cur" ]] && ! newer "$v" "$(version_of "$cur")"; then outcome publish "$v" false "Version $v isn't newer than the version running. Going back is root's: excalibur-view-apply-update --publish --downgrade. Nothing was changed."; exit 1; fi  # WHAT: strictly newer. WHY: review M2
    low="$(floor)"  # WHAT: the version last rolled back from. WHY: see floor
    if [[ -n "$low" ]] && ! newer "$v" "$low"; then outcome publish "$v" false "Version $low was rolled back on this server, so only a newer version goes in. Nothing was changed."; exit 1; fi  # WHAT: above the floor. WHY: the same
  fi
  finish "$v"  # WHAT: made and moved in. WHY: see finish
  switch "$base/releases/v$v" "$v" publish  # WHAT: switched and proven, or gone back. WHY: see switch
}

# WHAT: back to "previous" when the switch it undoes was less than 48 hours ago, then the same proof. The version left becomes the floor, and
#       "previous" and the switch time are cleared. WHY: one command back after a bad update, never forward again to the build refused
rollback() {
  local cur prev at now left low  # WHAT: the two releases, the switch time, now, the version left, the floor. WHY: see above
  action=rollback  # WHAT: what an unexpected failure is reported as. WHY: see on_error
  cur="$(readlink -e "$base/current" || true)"; prev="$(readlink -e "$base/previous" || true)"  # WHAT: where each points. WHY: see above
  if [[ -z "$prev" || ! -x "$prev/hyperview-server" || "$prev" == "$cur" ]]; then outcome rollback "" false "There's no earlier version kept to go back to."; exit 1; fi  # WHAT: something real to go back to. WHY: plain words
  at="$(head -c 20 "$state/switched-at" 2>/dev/null | tr -d '\n\r ' || true)"; now="$(date -u +%s)"  # WHAT: when the last switch was, and now. WHY: the 48 hours
  if [[ ! "$at" =~ ^[0-9]{1,15}$ ]] || (( now - at > window )); then outcome rollback "" false "The last update was more than 48 hours ago, so it can't be rolled back. Send a newer signed version instead."; exit 1; fi  # WHAT: only a recent update. WHY: see above
  left="$(version_of "${cur:-/nonexistent}")"  # WHAT: the version being left. WHY: it becomes the floor
  point "$base/current" "$prev"  # WHAT: switched back. WHY: see above
  if healthy ""; then
    low="$(floor)"  # WHAT: the floor so far. WHY: it only ever rises
    if [[ -z "$low" ]] || newer "$left" "$low"; then put refused "$left"; fi  # WHAT: the floor raised to the version left. WHY: it never comes back unless a newer one is signed
    rm -f "$base/previous" "$state/switched-at"  # WHAT: nothing kept to go forward to, no window open. WHY: see above
    outcome rollback "$(version_of "$prev")" true "Went back to version $(version_of "$prev"). Version $left won't be put in again."  # WHAT: done. WHY: plain words
    return 0
  fi
  point "$base/current" "${cur:-$prev}"; healthy "" || true  # WHAT: undone if the old one won't start. WHY: never left on a build that doesn't answer
  outcome rollback "$(version_of "$prev")" false "Version $(version_of "$prev") didn't start, so the server stayed on the newer one."  # WHAT: said plainly. WHY: see above
  exit 1
}

# WHAT: whether excalibur-view-apply.path is watching; when it isn't, its failed state is cleared and it is started again; the state after
#       that goes to watch.json. WHY: the server can't ask systemd (it is boxed in), so root tells it; and a stopped watcher comes back by itself
watch() {
  local was now  # WHAT: the state found, and after a restart. WHY: see above
  was="$(systemctl show -p ActiveState --value excalibur-view-apply.path 2>/dev/null || echo unknown)"  # WHAT: e.g. active, failed, inactive. WHY: see above
  now="$was"  # WHAT: the same unless restarted. WHY: see below
  if [[ "$was" != active ]]; then
    systemctl reset-failed excalibur-view-apply.path excalibur-view-apply.service >/dev/null 2>&1 || true  # WHAT: the failed state cleared. WHY: a failed unit can be started again
    systemctl start excalibur-view-apply.path >/dev/null 2>&1 || true  # WHAT: watching again. WHY: updates go in without anyone logging in
    now="$(systemctl show -p ActiveState --value excalibur-view-apply.path 2>/dev/null || echo unknown)"  # WHAT: the state now. WHY: reported as it is
  fi
  [[ "$was" =~ ^[a-z-]{1,20}$ ]] || was=unknown  # WHAT: plain words only. WHY: it goes into JSON
  [[ "$now" =~ ^[a-z-]{1,20}$ ]] || now=unknown  # WHAT: the same. WHY: the same
  put watch.json "$(printf '{"at":"%s","state":"%s","found":"%s"}' "$(date -u +%Y-%m-%dT%H:%MZ)" "$now" "$was")"  # WHAT: the state, and what was found. WHY: the server's report
}

# WHAT: the end of every run: a request this run took is removed if still there (a run that stopped early never loops), the busy marker goes
#       last, and the scratch folder is removed. WHY: the server may stage again only once root is done
finish_run() {
  if (( handled )); then drop_requests; fi  # WHAT: no request left behind. WHY: see above
  if (( busy_set )); then rm -f "$state/busy"; fi  # WHAT: free again. WHY: see above
  rm -rf "$work"  # WHAT: root's copies gone. WHY: no stray copies
}
trap finish_run EXIT

action=""  # WHAT: what is being done, for on_error. WHY: set by apply, publish and rollback
# WHAT: any command that fails unexpectedly: the outcome says so with the line, and the script stops (set -e). WHY: Fleet never sees an old outcome as the latest
on_error() { outcome "${action:-update}" "" false "The install stopped at line $1 of apply-update.sh. Check: journalctl -u excalibur-view-apply"; }
trap 'on_error $LINENO' ERR

if [[ "$(id -u)" -ne 0 ]]; then echo "Run it as root (or with sudo)." >&2; exit 2; fi  # WHAT: root needed. WHY: it switches releases and restarts the service
install -d -m 0755 -o root -g root "$state"  # WHAT: root's state folder. WHY: made on first use
case "${1:-}" in
  --watch) watch; exit 0 ;;  # WHAT: only the watch. WHY: it takes no lock and never changes a release
  --tools) tools; exit 0 ;;  # WHAT: only the backup's tools. WHY: setup.sh runs it once the work folder is made
  --publish|--rollback|"") ;;  # WHAT: the ways that change a release. WHY: they take the lock below
  *) echo "Use: excalibur-view-apply-update [--publish [--downgrade] | --rollback | --watch | --tools]" >&2; exit 2 ;;  # WHAT: the choices. WHY: plain words
esac
case "${2:-}" in
  ""|--downgrade) ;;  # WHAT: nothing more, or an older release on purpose. WHY: the only second word there is
  *) echo "Use: excalibur-view-apply-update --publish [--downgrade]" >&2; exit 2 ;;  # WHAT: anything else refused. WHY: plain words
esac
install -d -m 0700 -o root -g root "$incoming"  # WHAT: root's private folder. WHY: see the top of this file
install -d -m 0700 -o root -g root "$lockdir"  # WHAT: the lock's folder, root's alone. WHY: no other user can open the lock to hold it
exec 9> "$lockdir/lock"  # WHAT: the lock file, root's. WHY: one install at a time, however started
flock -w 600 9  # WHAT: waits up to 10 minutes for another install. WHY: never two at once
put busy "$(date -u +%Y-%m-%dT%H:%MZ)"; busy_set=1  # WHAT: the busy marker, with when. WHY: the server stages nothing new while root works

case "${1:-}" in
  --publish) publish "${2:-}" ;;  # WHAT: a release from publish.sh, or an older one root chose. WHY: see publish
  --rollback) rollback ;;  # WHAT: back to the release before. WHY: see rollback
  *)
    if as_view test -e "$stage/apply.request"; then  # WHAT: an update asked for. WHY: see the top of this file
      handled=1; apply  # WHAT: done, or the script stops with its outcome; the request is removed once copied. WHY: see apply
    fi
    ;;
esac
