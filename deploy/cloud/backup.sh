#!/usr/bin/env bash
# WHAT: one off-site backup now: the server's own nightly backup (crate::offsite), run by hand as the server's account: the database
#       and every drawing, each encrypted with age to the backup key's public half, sent to the company's Backblaze B2 bucket with
#       rclone and read back before it counts. Installed as /usr/local/sbin/excalibur-view-backup.
# WHY: docs/CLOUD-HOSTING.md; the server sends one every night at HYPERVIEW_OFFSITE_AT by itself, and Fleet shows its age
#      (backupDays); this is for the first one, and for checking by hand
set -euo pipefail  # WHAT: stop at the first error. WHY: a failed backup must fail loudly

if [[ "$(id -u)" -ne 0 ]]; then echo "Run it with sudo." >&2; exit 2; fi  # WHAT: root needed. WHY: it reads the settings
if ! grep -q '^HYPERVIEW_OFFSITE_TARGET=' /etc/excalibur-view/view.env; then  # WHAT: B2 not set up yet. WHY: nothing to send to
  echo "Backups aren't set up yet. Run: sudo excalibur-view-secrets backups, then sudo excalibur-view-secrets backup-key" >&2  # WHAT: what to do. WHY: plain words
  exit 1  # WHAT: a failure. WHY: no backup was made
fi
exec /usr/local/sbin/excalibur-view-console --offsite-backup  # WHAT: the backup, as the server's account, with no terminal. WHY: its last line says DONE, or why not
