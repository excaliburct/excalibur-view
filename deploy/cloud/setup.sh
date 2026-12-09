#!/usr/bin/env bash
# WHAT: turns a fresh Ubuntu 24.04 machine made with deploy/cloud/cloud-init.yaml into one company's Excalibur View server: the
#       packages (Caddy for HTTPS, age and rclone for the off-site backup), the hyperview service user and its folders, the settings
#       files, root's copy of the release key, the service (cloud mode), the web front, the update units and the helper commands.
#       Run as the deploy user with sudo, once; running it again changes nothing already in place (settings and secrets are never
#       replaced). Usage:
#         sudo ./setup.sh acme.view.excaliburct.com --name "Acme Steel" [--volume /mnt/acme_view] [--local-ca]
#       --volume: where DigitalOcean mounted a Block Storage Volume; /var/lib/excalibur-view is then the volume's excalibur-view
#                 folder (a bind mount in /etc/fstab), set before anything writes there.
#       --local-ca: HTTPS from Caddy's own local authority instead of Let's Encrypt. Only for a rehearsal machine nobody outside reaches.
#       No release is put in here: deploy/cloud/publish.sh sends a signed one next.
# WHY: docs/CLOUD-HOSTING.md; every company's machine is set up the same way, by one command stage V2 can run, and nothing secret
#      ever leaves it. Modelled on Roundtable's deploy/setup.sh
set -euo pipefail  # WHAT: stop at the first error, unset variable or failed pipe. WHY: a half-done setup must not look done

domain="${1:-}"; shift || true  # WHAT: the server's web address, without https://. WHY: Caddy gets its certificate for it
name=""; volume=""; tls=""  # WHAT: the company's name, the data volume's folder, and the HTTPS line for Caddy. WHY: set from the options below
while (( $# )); do
  case "$1" in
    --name) name="${2:-}"; shift 2 ;;  # WHAT: what the company calls itself. WHY: it shows in every seat's title bar
    --volume) volume="${2:-}"; shift 2 ;;  # WHAT: the data volume's mount folder. WHY: DigitalOcean mounts a volume at /mnt/<its name>
    --local-ca) tls="tls internal"; shift ;;  # WHAT: Caddy's own local authority. WHY: a rehearsal machine has no public address for Let's Encrypt
    *) echo "Unknown option $1. Usage: sudo ./setup.sh acme.view.excaliburct.com --name \"Acme Steel\" [--volume /mnt/acme_view] [--local-ca]" >&2; exit 2 ;;  # WHAT: refused. WHY: plain words
  esac
done
if [[ ! "$domain" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$ || ${#domain} -gt 200 ]]; then  # WHAT: a plain host name only. WHY: it goes into config files
  echo "Give the web address first, like: sudo ./setup.sh acme.view.excaliburct.com --name \"Acme Steel\"" >&2  # WHAT: how to run it. WHY: plain words
  exit 2  # WHAT: refused. WHY: nothing was changed
fi
plain_name='^[A-Za-z0-9][-A-Za-z0-9 .,&'"'"'()]{0,98}[A-Za-z0-9.)]$'  # WHAT: letters, digits, spaces and . , & ' ( ) - only, 2 to 100 characters. WHY: kept in a variable so bash reads the brackets as a pattern
if [[ ! "$name" =~ $plain_name ]]; then  # WHAT: a plain company name. WHY: it goes into a settings file between double quotes
  echo "Give the company's name, like: --name \"Acme Steel\" (letters, digits, spaces and . , & ' ( ) - only)." >&2  # WHAT: refused. WHY: plain words
  exit 2  # WHAT: refused. WHY: nothing was changed
fi
if [[ -n "$volume" && ! "$volume" =~ ^/mnt/[A-Za-z0-9_-]{1,64}$ ]]; then  # WHAT: a plain /mnt/<name> only. WHY: it goes into /etc/fstab
  echo "Give the volume's folder as DigitalOcean shows it, like: --volume /mnt/acme_view" >&2  # WHAT: how to run it. WHY: plain words
  exit 2  # WHAT: refused. WHY: nothing was changed
fi
if [[ "$(id -u)" -ne 0 ]]; then echo "Run it with sudo." >&2; exit 2; fi  # WHAT: root needed. WHY: packages, users, services

here="$(cd "$(dirname "$0")" && pwd)"  # WHAT: this kit's folder. WHY: the unit and helper files sit beside it
export DEBIAN_FRONTEND=noninteractive  # WHAT: apt never asks questions. WHY: the script runs unattended

# ---------------------------------------------------------------- packages
apt-get update -q  # WHAT: fresh package lists. WHY: install current versions
apt-get install -y -q debian-keyring debian-archive-keyring apt-transport-https curl gnupg openssl age rclone  # WHAT: tools the server needs. WHY: Caddy's repository, signature checks, and the off-site backup's encryption and upload
if [[ ! -f /usr/share/keyrings/caddy-stable-archive-keyring.gpg ]]; then  # WHAT: Caddy's signing key, once. WHY: its packages are checked against it
  curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/gpg.key' | gpg --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg  # WHAT: the key. WHY: see above
  curl -1sLf 'https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt' -o /etc/apt/sources.list.d/caddy-stable.list  # WHAT: Caddy's official repository. WHY: Ubuntu's own Caddy is older
  apt-get update -q  # WHAT: lists again with Caddy's repository. WHY: so it can be installed
fi
apt-get install -y -q caddy  # WHAT: the web front: HTTPS certificates from Let's Encrypt, renewed by itself. WHY: the Office Server listens only on this machine

# ---------------------------------------------------------------- the service user
id hyperview >/dev/null 2>&1 || useradd --system --home /var/lib/excalibur-view --shell /usr/sbin/nologin hyperview  # WHAT: the user the server runs as. WHY: it can't log in and owns only its own folder

# ---------------------------------------------------------------- the data volume (only when one is given)
fstab=/etc/fstab  # WHAT: the file of mounts made at boot. WHY: the bind mount is kept there
home=/var/lib/excalibur-view  # WHAT: the service's folder: its data and its off-site work folder. WHY: on the volume when one is given
if [[ -n "$volume" ]]; then
  if ! mountpoint -q "$volume"; then echo "$volume isn't a mounted volume. Attach it in DigitalOcean with Automatically Format & Mount, then run this again." >&2; exit 2; fi  # WHAT: the volume is really there. WHY: never the boot disk by mistake
  install -d -m 0750 -o hyperview -g hyperview "$volume/excalibur-view"  # WHAT: the folder on the volume. WHY: the bind mount's source
  install -d -m 0750 -o hyperview -g hyperview "$home"  # WHAT: the folder it is mounted on. WHY: a bind mount needs one
  if ! mountpoint -q "$home" && [[ -n "$(ls -A "$home")" ]]; then echo "$home already has data on the boot disk. Stop excalibur-view, move it into $volume/excalibur-view, then run this again." >&2; exit 2; fi  # WHAT: never hide data under the mount. WHY: it would look lost
  src="$(findmnt -no SOURCE "$volume")"; dev=""  # WHAT: the volume's disk, and its lasting name. WHY: /dev/sdX can change between boots
  for l in /dev/disk/by-id/scsi-0DO_Volume_*; do if [[ -e "$l" && "$(readlink -f "$l")" == "$(readlink -f "$src")" ]]; then dev="$l"; fi; done  # WHAT: DigitalOcean's by-id name for that disk. WHY: the same every boot
  if [[ -n "$(awk -v m="$volume" '$1 !~ /^#/ && $2 == m' "$fstab")" ]]; then
    :  # WHAT: the volume's own line is there (DigitalOcean's Automatically Format & Mount writes it). WHY: added once only
  elif [[ -n "$dev" ]]; then
    printf '%s\n' "$dev $volume ext4 defaults,nofail,discard,noatime 0 2" >> "$fstab"  # WHAT: the volume mounted at every boot. WHY: the bind mount below needs it
  else
    echo "Couldn't find the DigitalOcean name of the disk at $volume. Add its line to $fstab by hand, then run this again." >&2; exit 2  # WHAT: refused. WHY: plain words
  fi
  bind="$volume/excalibur-view $home none bind,nofail,x-systemd.requires-mounts-for=$volume 0 0"  # WHAT: the bind mount. WHY: nofail: the machine still boots without the volume; requires-mounts-for: the volume mounts first
  have="$(awk -v d="$home" '$1 !~ /^#/ && $2 == d { print $1, $4 }' "$fstab")"  # WHAT: what /etc/fstab already mounts at the folder. WHY: added once only
  if [[ -z "$have" ]]; then
    printf '%s\n' "$bind" >> "$fstab"  # WHAT: the bind mount, kept for every boot. WHY: see above
  elif [[ ! "$have" =~ ^"$volume/excalibur-view "(.*,)?bind(,|$) ]]; then
    echo "$fstab already mounts something else at $home ($have). Fix it by hand, then run this again." >&2; exit 2  # WHAT: never two mounts at one place. WHY: plain words
  fi
  systemctl daemon-reload  # WHAT: systemd reads /etc/fstab again. WHY: its mount unit for the folder
  if ! mountpoint -q "$home"; then mount "$home"; fi  # WHAT: mounted now. WHY: before anything writes data
fi
install -d -m 0750 -o hyperview -g hyperview "$home"  # WHAT: the service's folder. WHY: readable by the service only
install -d -m 0700 -o hyperview -g hyperview "$home/data"  # WHAT: the drawings, the database and the log. WHY: HYPERVIEW_DATA; the service's alone
install -d -m 0700 -o hyperview -g hyperview "$home/offsite"  # WHAT: the off-site backup's work folder, apart from the data. WHY: HYPERVIEW_OFFSITE_WORK; the server refuses one others could change (crate::offsite)

# ---------------------------------------------------------------- release folders (root's; deploy may write only its upload folder)
install -d -m 0755 -o root -g root /opt/excalibur-view /opt/excalibur-view/releases  # WHAT: "current", "previous" and the releases, root's. WHY: only root's install script changes what runs
install -d -m 0700 -o root -g root /opt/excalibur-view-incoming  # WHAT: root's private folder where each release is made. WHY: see apply-update.sh
install -d -m 0755 -o deploy -g deploy /opt/excalibur-view-upload  # WHAT: deploy's upload folder. WHY: publish.sh copies a signed release here; root reads it as deploy
setpriv --reuid=deploy --regid=deploy --clear-groups --no-new-privs -- mkdir -p /opt/excalibur-view-upload/server  # WHAT: the release's folder, made by deploy itself. WHY: root never makes or changes anything inside deploy's folder
install -d -m 0755 -o root -g root /var/lib/excalibur-view-update  # WHAT: root's folder for the update's outcome. WHY: readable by the server, written only by root
install -d -m 0750 -o root -g hyperview /etc/excalibur-view  # WHAT: the settings folder. WHY: the service reads it, no one else

# ---------------------------------------------------------------- settings
if [[ ! -f /etc/excalibur-view/view.env ]]; then  # WHAT: the plain settings, once. WHY: later edits by hand are kept
  cat > /etc/excalibur-view/view.env <<EOF
# WHAT: the Office Server's plain settings in the cloud (nothing secret). WHY: read by excalibur-view.service; docs/CLOUD-HOSTING.md lists each
HYPERVIEW_CLOUD=on
HYPERVIEW_LISTEN=127.0.0.1:8714
HYPERVIEW_DATA=${home}/data
HYPERVIEW_NAME="${name}"
HYPERVIEW_OFFSITE_WORK=${home}/offsite
HYPERVIEW_OFFSITE_AT=02:30
HYPERVIEW_CHANNEL=stable
# HYPERVIEW_OFFSITE_TARGET is set by: sudo excalibur-view-secrets backups
EOF
fi
chown root:hyperview /etc/excalibur-view/view.env && chmod 0640 /etc/excalibur-view/view.env  # WHAT: the service reads it. WHY: see above
if [[ ! -f /etc/excalibur-view/secrets.env ]]; then  # WHAT: an empty secrets file, once. WHY: excalibur-view-secrets fills it from the server's console
  install -m 0640 -o root -g hyperview /dev/null /etc/excalibur-view/secrets.env  # WHAT: made private and empty. WHY: secrets are typed in on the server only
fi
install -m 0644 -o root -g root "$here/release-public-key.txt" /etc/excalibur-view/release-public-key.txt  # WHAT: the release key's public half, root's own copy. WHY: apply-update.sh checks every server program's signature with it, not the server's word

# ---------------------------------------------------------------- helper commands
install -m 0755 "$here/excalibur-view-secrets" /usr/local/sbin/excalibur-view-secrets  # WHAT: the command typed in the server's console. WHY: secrets go in on the server only
install -m 0755 "$here/excalibur-view-console" /usr/local/sbin/excalibur-view-console  # WHAT: the server's own console commands, as its user with its settings. WHY: invitations, backups and the drill
install -m 0755 "$here/backup.sh" /usr/local/sbin/excalibur-view-backup  # WHAT: an off-site backup now. WHY: the first one, and a check by hand; the server runs one every night itself
install -m 0755 "$here/restore-test.sh" /usr/local/sbin/excalibur-view-restore-test  # WHAT: proves a backup comes back. WHY: a backup never tested isn't a backup
install -m 0755 "$here/lock-deploy.sh" /usr/local/sbin/excalibur-view-lock-deploy  # WHAT: narrows the deploy login once everything is set up. WHY: see lock-deploy.sh
install -m 0755 "$here/apply-update.sh" /usr/local/sbin/excalibur-view-apply-update  # WHAT: puts in a signed server release, as root. WHY: see apply-update.sh

# ---------------------------------------------------------------- the service, the web front, the update units
install -m 0644 "$here/excalibur-view.service" /etc/systemd/system/excalibur-view.service  # WHAT: the server as a service. WHY: starts at boot, restarts if it stops
install -m 0644 "$here/excalibur-view-apply.path" /etc/systemd/system/excalibur-view-apply.path  # WHAT: watches for an update the server staged. WHY: see the unit
install -m 0644 "$here/excalibur-view-apply.service" /etc/systemd/system/excalibur-view-apply.service  # WHAT: one install run. WHY: started by the path unit
install -m 0644 "$here/excalibur-view-apply-watch.service" /etc/systemd/system/excalibur-view-apply-watch.service  # WHAT: one check of the watcher. WHY: see the unit
install -m 0644 "$here/excalibur-view-apply-watch.timer" /etc/systemd/system/excalibur-view-apply-watch.timer  # WHAT: every 5 minutes. WHY: see the unit
sed -e "s/__DOMAIN__/${domain}/g" -e "s/__TLS__/${tls}/" "$here/Caddyfile" > /etc/caddy/Caddyfile  # WHAT: the web front for this address. WHY: HTTPS in front of the service
caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile >/dev/null  # WHAT: Caddy's own check of the settings. WHY: a mistake stops setup here, not the web front later
systemctl daemon-reload  # WHAT: systemd reads the new units. WHY: they were just written
systemctl enable excalibur-view.service excalibur-view-apply.path excalibur-view-apply-watch.timer >/dev/null  # WHAT: all three start at boot. WHY: the server and its updates run without anyone; the server itself starts once publish.sh puts a release in
systemctl restart caddy  # WHAT: the web front with its new settings. WHY: it asks for the certificate once the address points here
systemctl start excalibur-view-apply.path excalibur-view-apply-watch.timer  # WHAT: update requests watched, and the watcher checked. WHY: Fleet's updates go in once the maintenance key is set
/usr/local/sbin/excalibur-view-apply-update --watch  # WHAT: the first check now. WHY: Fleet's report knows the watcher's state from the start
/usr/local/sbin/excalibur-view-apply-update --tools  # WHAT: the backup's age and rclone, copied in. WHY: the server runs only its own copies

echo "Set up for https://${domain}. Next: send a signed release with deploy/cloud/publish.sh, then put the secrets in with 'sudo excalibur-view-secrets' (docs/CLOUD-HOSTING.md)."  # WHAT: what comes next. WHY: plain words
