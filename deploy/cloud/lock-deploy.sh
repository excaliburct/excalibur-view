#!/usr/bin/env bash
# WHAT: run once setup is finished ("sudo excalibur-view-lock-deploy", from the server's console): narrows the deploy login from full
#       admin (root, no password) to two commands: restarting the server, and putting in a newer signed release publish.sh copied
#       over. Going back to an older release is root's alone (excalibur-view-apply-update --rollback or --publish --downgrade). Run it last, after every secret is in and the first release runs: once locked, deploy
#       can't use sudo for anything else. To undo, log in as root through DigitalOcean's Recovery Console (the droplet's page:
#       Access, Reset root password, then Recovery Console) and run "excalibur-view-lock-deploy --undo".
#       Installed as /usr/local/sbin/excalibur-view-lock-deploy.
# WHY: docs/CLOUD-HOSTING.md; the HP's key then can't become root on the machine, so a stolen key can only restart the server or send a
#      release root checks against the release key itself. Modelled on Roundtable's deploy/lock-deploy.sh
set -euo pipefail  # WHAT: stop at the first error. WHY: a half-written sudoers file could lock everyone out

if [[ "$(id -u)" -ne 0 ]]; then echo "Run it with sudo." >&2; exit 2; fi  # WHAT: root needed. WHY: it edits sudo's rules
full=/etc/sudoers.d/90-cloud-init-users  # WHAT: cloud-init's full-admin rule for deploy. WHY: the one being narrowed
kept=/root/90-cloud-init-users.full  # WHAT: where the full rule is kept while locked. WHY: --undo puts it back
narrow=/etc/sudoers.d/91-excalibur-view-deploy  # WHAT: the narrow rule. WHY: releases still go in

if [[ "${1:-}" == "--undo" ]]; then  # WHAT: back to full admin. WHY: re-running setup.sh or changing a secret needs it
  if [[ -f "$kept" ]]; then install -m 0440 "$kept" "$full" && rm -f "$kept"; fi  # WHAT: the full rule back. WHY: see above
  rm -f "$narrow"  # WHAT: the narrow rule removed. WHY: the full one covers it
  usermod -aG sudo deploy  # WHAT: deploy back in the sudo group. WHY: as cloud-init made it
  echo "deploy is full admin again. Lock it again when you're done: sudo excalibur-view-lock-deploy"  # WHAT: done. WHY: plain words
  exit 0
fi

tmp="$(mktemp)"  # WHAT: the new rule written aside first. WHY: checked before it is used
echo 'deploy ALL=(root) NOPASSWD: /usr/bin/systemctl restart excalibur-view.service, /usr/local/sbin/excalibur-view-apply-update --publish' > "$tmp"  # WHAT: the restart, and root's install of a copied release (it checks the signature, and that the release is newer than what runs and than any version rolled back). WHY: all publish.sh needs; review M2: a rollback, or an older release on purpose, is root's alone, so a stolen key can't put an old signed build back or pin the server on one
visudo -cf "$tmp" >/dev/null  # WHAT: sudo's own check of the rule. WHY: a broken file could lock everyone out
install -m 0440 "$tmp" "$narrow" && rm -f "$tmp"  # WHAT: the narrow rule in place. WHY: see above
if [[ -f "$full" ]]; then mv "$full" "$kept"; fi  # WHAT: the full rule set aside, not deleted. WHY: --undo puts it back
if id -nG deploy | tr ' ' '\n' | grep -qx sudo; then gpasswd -d deploy sudo >/dev/null; fi  # WHAT: deploy out of the sudo group. WHY: the group's own rule (any command, with a password) would be the one way round the narrow rule if deploy ever had a password
visudo -c >/dev/null  # WHAT: every sudo rule checked together. WHY: the same
echo "deploy can now only restart the server and put in a newer signed release. Going back is root's, through DigitalOcean's Recovery Console, as is undoing this: excalibur-view-lock-deploy --undo"  # WHAT: done. WHY: plain words
