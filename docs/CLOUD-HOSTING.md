# Excalibur View in Excalibur's cloud

One company's Office Server on its own small machine in our cloud, set up like Roundtable's. Owner's calls (Creede,
2026-12-09): one server per company; a company's server exists only while it pays (made on payment, torn down after
cancelling, a final export kept for them); sign-up is self-serve with a card; self-hosting stays free. Prices: View Cloud
Team $149/month, Office $299/month, extra people $15/month, storage $25 per 250 GB, $500 to move a company in for them.
Roundtable subscribers get it free. Excalibur CAD and Archetype are $25 a month per company each, unlimited users,
charged whether the company hosts its own server or uses ours; in our cloud they run on the same server as View.

This file covers stage V1 (built, rehearsed on a local machine, no paid server yet) and the design for V2 (making and
removing a company's server on payment). It is also the runbook for a company's server until V2 automates it.

## What V1 built

### The Office Server, safe on the open internet (0.8.4)

The same program an office runs in its building, started with `HYPERVIEW_CLOUD=on` (`crates/server/src/cloud.rs`):

| | In the cloud | Why |
|---|---|---|
| Who it listens to | 127.0.0.1:8714 only. It won't start on any other address, or with its own HTTPS | the web front on the same machine (Caddy) is the only thing the internet reaches |
| HTTPS only | a request is served only if Caddy passed it on and says the caller came in over HTTPS (`X-Forwarded-Proto: https`); anything else gets 426 before its body is read. Caddy refuses plain HTTP outright (403, no redirect), and every answer says Strict-Transport-Security for a year | no password or drawing ever crosses the internet unencrypted, even by mistake |
| Who counts as outside | everybody. No claiming the server, no open joining, no upgrade grace, no computer asking in without a code or an invitation | there is no office network in a data centre |
| Each caller's address | the last `X-Forwarded-For` entry, the one Caddy adds. `CF-Connecting-IP` and `X-Real-IP` are never believed (Caddy passes them through as the caller wrote them, and the Caddyfile strips them too) | the wrong-guess limits count each caller by its real address; a guesser can't be somebody new each time |
| Broadcast, tunnel | neither: no answer on UDP 8715, and remote access through a Cloudflare tunnel is refused | the machine has its own public address |
| Change notices | to a public address only: never this machine (`localhost`, 127.0.0.1, ::1, however written) or a private network, checked when the address is given and again at every connection | the machine's own services are no program's to be told |
| Join code | always runs out: a week unless the administrator picks up to 90 days; "Forever" and open joining are refused. A code that never ran out, moved in from an office, is given a week at the first start (written in the audit log) | a code shared in a group chat stops working |
| The first administrator | an invitation made on the machine itself: `sudo excalibur-view-console --invite-admin owner@acme.com`. Their account is an administrator's and their computer the admin computer. The API never makes an administrator's invitation | nobody can claim a cloud server over the internet |
| Its own updates | never put in by the server. A signed update Fleet pushes (or the feed offers) is checked, then left for root (below) | the server runs boxed in as its own account |
| Fleet's key | only its SHA-256 is on the machine (`HYPERVIEW_MAINTENANCE_KEY_SHA256`) | a stolen settings file opens nothing |
| Its log | written to `data/hyperview-server.log` (10 MB, one older file), where Fleet's log view reads it | the machine has nobody at its console |

On every server, cloud or not:

- **A join code runs out in a week** when nobody says otherwise: a new office's first code, and every new code. Forever
  is still there for an office's own server, as a choice (Office panel: 7 days, 30 days, 90 days, Forever).
- **Invitations** (one code for one person's email, used once): a week unless said, a month at most, at most 200 waiting.
  Made, listed (with "ran out" said plainly) and thrown away from Studio, Office, Invitations in the desktop app. A
  forwarded invitation is refused for anyone else's email, without naming whose it is, and trying it that way doesn't
  clear the caller's count of wrong tries. An invitation's code is five words and twelve hex digits (about 2^72), longer
  than a join code (about 2^40), because it is pasted, never typed. It is used up in the same step the account is made.
  An administrator's invitation (made on the server) is never listed through the API.
- **An invitation for somebody who already has an account brings in their new computer**, with their own password
  (counted like any sign-in). The account keeps its own role and name whatever the invitation said, and the computer
  comes in as an ordinary one. This is how a person gets a second computer onto a cloud server, where no computer can
  ask from an office network.
- **Every administrator action on joining and invitations is in the audit log**: each change to how people join (what
  changed, never the code), each invitation made (for whom, as what, until when), used, and thrown away (whose).
  Throwing away a code that doesn't exist is a 404, never a line saying one went.

Rate limits (`crates/server/src/patience.rs`, unchanged and now proven through a proxy): joining 3 tries free then a wait
that doubles to an hour; signing in 5 free then up to 15 minutes, by account and by caller; Fleet's key 5 free then up to
an hour. In the cloud a computer that isn't approved never reaches the sign-in at all (the device gate refuses it first),
so passwords can't be guessed from the internet without an approved computer.

Proven by `crates/server/tests/in_the_cloud.rs` (a real server in cloud mode, called the way Caddy calls it) and the unit
tests in `crate::cloud` and `crate::fleet`.

### The deploy kit (`deploy/cloud/`)

Modelled on Roundtable's (`docs/DEPLOY.md` in that repo). Everything a company's machine needs, and nothing secret.

| File | What it is |
|---|---|
| `cloud-init.yaml` | The new machine's "User data": the `deploy` login with the HP's View cloud key only, no passwords or root logins, SSH for `deploy` only with no forwarding, firewall (22, 80, 443), automatic security updates, fail2ban. `user-data.sh <key.pub>` fills the key in. |
| `setup.sh` | Run once over SSH: Caddy, age and rclone, the `hyperview` service user, its folder (on a DigitalOcean volume when `--volume` is given), the release folders, the settings files, root's copy of the release key, the service, the web front, the update units and the helper commands. Safe to run again. |
| `excalibur-view.service` | The server as a locked-down systemd service: its own account, only its folder writable, no new privileges, no devices, no namespaces, restarts if it stops. |
| `Caddyfile` | HTTPS for the company's address (Let's Encrypt; `--local-ca` for a rehearsal), every request passed to 127.0.0.1:8714 with the spoofable address headers stripped, plain HTTP refused, security headers, HTTP/1.1 and 2 only, and Caddy's settings endpoint (localhost:2019) switched off, so no account on the machine can rewrite the web front. |
| `excalibur-view-secrets` | Typed in on the server: `maintenance` (Fleet's key, only its SHA-256 kept), `backups` (the Backblaze B2 key and bucket), `backup-key` (the public half of the key that locks the backups). Each is hidden as it is typed, checked for its shape, and never in the repo, the HP or a chat. Piped in, it works for a provisioner too, never on a command line. |
| `excalibur-view-console` | The server's own console commands, run as its account with its settings, in a session of their own with no terminal: `--invite-admin`, `--make-admin`, `--offsite-backup`, `--offsite-drill`... Never a second server. |
| `backup.sh` | An off-site backup now (`excalibur-view-backup`). The server makes one itself every night at 02:30 UTC. |
| `restore-test.sh` | The restore drill (`excalibur-view-restore-test`): the backup key's private half typed in hidden, kept only in memory-backed `/run` for the minutes the drill takes, then deleted with everything restored. |
| `apply-update.sh` + `excalibur-view-apply.path` / `.service` | Root's install script: checks every server program's signature itself against `/etc/excalibur-view/release-public-key.txt`, puts it in as a new release, switches, proves it answers with the new version within 60 s, and goes back if it doesn't. Also `--publish` (a signed release sent by `publish.sh`, newer than what runs and than any version rolled back), `--rollback` (root's alone, within 48 hours; the version left is never taken again), `--publish --downgrade` (root's alone, an older release on purpose) and `--watch`. Every switch and outcome goes to disk at once. |
| `excalibur-view-apply-watch.service` / `.timer` | Every 5 minutes: root's update watcher checked and started again if it stopped; its state written for Fleet. |
| `publish.sh` | Run on the HP: puts a signed release (its `release.json` and the program) on a company's server. |
| `lock-deploy.sh` | Run last: the deploy login may then only restart the server and put in a newer signed release, and is taken out of the sudo group. Going back to an older release is root's, through DigitalOcean's Recovery Console. |
| `release-public-key.txt` | The release key's public half, the same list as `crates/hyperview/src/trust.rs` (a test checks). |

The off-site backup is the server's own (README, "Off-site backups"): the database and every drawing encrypted with age
to the backup key's public half, sent with rclone to the company's B2 bucket (`rclone:b2:<bucket>/view`,
`hard_delete` on so pruned nights really go), read back before it counts, 7 nights, 4 weeks and 12 months kept.
Fleet sees its age (`backupDays`) and when a restore was last proven. The private half of the backup key never sits on
the machine: Creede keeps it in the password manager, as Roundtable's backup password.

## Making a company's server (by hand, until V2)

1. **DigitalOcean**: Create, Droplets. Region SFO3. Ubuntu 24.04 (LTS) x64. Basic, 2 GB / 1 vCPU ($12/month). Optional
   Block Storage volume for the drawings (Automatically Format & Mount). SSH key "Excalibur HP (View cloud)". Advanced:
   User data = the output of `deploy/cloud/user-data.sh ~/.ssh/view_cloud_ed25519.pub`. Monitoring on. Daily backups on.
   Hostname `view-<company>`. Tag `view-cloud`.
2. **Cloudflare** (excaliburct.com): an A record `<company>.view` to the droplet's address, DNS only (grey cloud), so
   Caddy gets its own certificate and sees real callers.
3. **Before the first login**, read the machine's SSH fingerprint in DigitalOcean's console
   (`ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`) and compare it with what the first connection shows.
4. **From the HP**: copy `deploy/cloud/` over and run
   `sudo ./setup.sh <company>.view.excaliburct.com --name "<Company name>" [--volume /mnt/<volume>]`.
5. **The first release**: `deploy/cloud/publish.sh deploy@<company>.view.excaliburct.com release.json ExcaliburView-Server-linux`
   with the newest release's own files. Root checks the signature against the release key and starts it.
6. **Secrets, on the server's console**: `sudo excalibur-view-secrets maintenance` (the key also typed into Fleet for this
   install), `sudo excalibur-view-secrets backups` (a B2 application key for this company's bucket only),
   `sudo excalibur-view-secrets backup-key` (the age1... line).
7. **First backup and its proof**: `sudo excalibur-view-backup`, then `sudo excalibur-view-restore-test`.
8. **The company's administrator**: `sudo excalibur-view-console --invite-admin owner@company.com` prints a code that
   works once for a week. They open Excalibur View, type `https://<company>.view.excaliburct.com`, choose "I haven't got
   an account yet" and type it. From then on they invite their own people from Studio, Office, Invitations.
9. **Fleet**: add the install with the address and the maintenance key.
10. **Lock**: `sudo excalibur-view-lock-deploy`. Undo only through DigitalOcean's Recovery Console.

## Updates

1. Fleet pushes the release's `linux-x64-server` part to `POST /api/admin/update` with the maintenance key (or the server
   finds it on the publisher's feed). The server checks the signature against the keys built in, that it is its own
   platform, newer than what runs, not the version this server was rolled back from, and covered by its licence. It then
   writes, into `data/server-update/` and nowhere else: the program, the exact signed message, its signature, and
   `apply.request` last. One waits at a time; none while root is busy.
2. `excalibur-view-apply.path` (root) sees the request and runs the install script, which copies the files as the server's
   account, removes the request, and trusts none of the server's checks: it verifies the signature itself with openssl,
   reads the platform, size, SHA-256 and version only from the signed message, and refuses anything not newer than the
   running release or the rolled-back floor.
3. It makes the release in root's private folder, moves it into `/opt/excalibur-view/releases/v<version>`, points
   `current` at it (the one before kept as `previous`), restarts, and waits up to 60 s for `/api/version` to say the new
   version. If it doesn't, `current` goes back. The outcome goes to `/var/lib/excalibur-view-update/last.json`, which
   Fleet's report shows (`update`), with whether root's watcher is running.
4. Rollback: as root (DigitalOcean's Recovery Console once the machine is locked), `excalibur-view-apply-update --rollback`
   within 48 hours. The version left is refused from then on, by root and by the server, which no longer fetches it.
   A stolen deploy key can't roll back or put an older signed release in: an old build with a known fault stays out.

Nothing unsigned ever runs on a cloud server, the first release included: `publish.sh` goes through the same check.

## The rehearsal (2026-12-09)

Run end to end on a local Ubuntu 24.04 machine: the official cloud image (`noble-server-cloudimg-amd64.img`, checked
against Ubuntu's SHA256SUMS) under QEMU 10.2 on ws1, software emulation (the build account has no KVM), 4 cores and 4 GB.
Its User data came from `user-data.sh` and was served to it the way a cloud gives it (NoCloud). Ports 22, 443 and 80 were
forwarded to ws1's own loopback; ws1 doesn't let SSH pass through it, so the HP drove ws1 and ws1 drove the machine.
The address was `acme.127-0-0-1.sslip.io` (a public name that looks up to 127.0.0.1).

Rehearsal-only, and nowhere in the kit: a throwaway SSH key, a throwaway release key (put in root's key file after the
machine had refused a build it signed while trusting the real key), a throwaway backup key, Caddy's local authority
(`--local-ca`) in place of Let's Encrypt, made-up but well-formed B2 values, and a folder on the machine standing in for
the B2 bucket (rclone's `b2` remote made an alias of it; the server's rclone path is otherwise the same). A server
update was left in the staging folder exactly as `stage_for_root` leaves one, because the real server takes a pushed
update only when the real release key signed it; the server's own staging is proven by the unit tests.

**Run 1 (exploratory, 19:24-19:56 UTC).** Every step below, by hand, with three faults found in the kit, all fixed:
1. ufw's `limit` on SSH locked the deploy login out after six quick connections (setup, then publish): now `allow`,
   with fail2ban still banning addresses that fail.
2. A secret piped in without a final line break was taken as nothing: the secrets tool and the drill now take it.
3. Caddy advertised HTTP/3 on a UDP port the firewall keeps shut, and named itself (`Server`, `Via`): both gone.
Also learned: the stand-in folder needs `daily`, `weekly`, `monthly` and `blobs` made first (a B2 bucket lists an empty
prefix as empty; a local folder doesn't), and the server mirrors the publisher's seat installers (about 150 MB), which
the backup then carries.

**Run 2 (clean, the fixed kit, 20:09-20:29 UTC).** A fresh machine through every step unattended: all held but one. The
machine's power was pulled seconds after a release was switched in, and it came back on the release before: the switch
had not reached the disk. Root's script now syncs every switch and outcome.

**Run 3 (clean, after the security review's fixes, 20:40-20:57 UTC).** Every step held (35 of 35):

| Step | Result |
|---|---|
| 1. Fresh machine, first boot with the kit's User data | no errors; firewall 22 (OpenSSH), 80, 443; SSH keys only, no root, `deploy` only, no forwarding; deploy's password locked; fail2ban and automatic updates on. 578 s under emulation (a droplet takes about a minute) |
| 2. `setup.sh acme.127-0-0-1.sslip.io --name "Acme Steel" --local-ca` over SSH | done in 179 s; `caddy validate` passed |
| 3. `publish.sh` with a build the real release key never signed | refused by root: "It isn't signed by the release key. Nothing was changed." |
| 4. `publish.sh` with the signed 0.8.4 (throwaway key put in root's file) | "Version 0.8.4 is running."; listening on 127.0.0.1:8714 only, Caddy on 80 and 443, nothing on UDP 8715 |
| 5. HTTPS from outside | 200, with Strict-Transport-Security, X-Frame-Options, X-Content-Type-Options, Referrer-Policy; no Server, Via or Alt-Svc |
| | plain HTTP: 403, not redirected; straight to 8714 on the machine: 426; TLS 1.1: refused |
| 6. Fleet's key piped into `excalibur-view-secrets maintenance` | only its SHA-256 on the machine (the key itself found nowhere); Fleet's `/api/admin/ops` 200 with it, 401 without |
| 7. B2 key, bucket and backup key's public half | rclone.conf the server's own, 0600; target `rclone:b2:excalibur-view-acme/view` |
| 8. `--invite-admin owner@acme.test`, then the test client (`crates/server/examples/cloud_join.rs`) through Caddy | administrator in by the invitation, their computer the admin computer; a job made; Dana invited and in on her computer, sees the job; the invitation refused a second time; her new laptop refused without her password, in with it, her role unchanged, an ordinary computer; a code nobody was given refused; nothing left waiting |
| 9. Six join guesses with a new made-up address in X-Forwarded-For, CF-Connecting-IP and X-Real-IP each time | 403 403 429 429 429 429: counted as the one caller Caddy saw |
| 10. `excalibur-view-backup`, Fleet's view, `excalibur-view-restore-test` with the private key piped in | DONE (read back before it counts); Fleet's `backupDays` 0.00007; RESTORE DRILL PASSED; no key and no restored copy left on the machine |
| 11. Update to 0.8.5 through root's watcher | "Version 0.8.5 is running." in seconds |
| | refused, nothing changed, each time: a byte added after signing; a byte changed, same size; a signature that doesn't verify; a good signature over the desktop's platform; an older signed version |
| | a signed 0.8.7 that answers as 0.8.4: put in, failed its check, root went back to 0.8.5 |
| | rollback to 0.8.4; 0.8.5 then refused when offered again |
| 12. `excalibur-view-lock-deploy` | deploy: nothing else as root, out of the sudo group, may restart the server; may not roll back or ask for an older release; may not put back 0.8.5 (rolled back) or 0.8.4 (older); may put in the newer 0.8.6. Caddy's settings endpoint closed to every account |
| 13. Power pulled, machine started again | the server answers over HTTPS on 0.8.6, the release it had; every unit active again |

systemd's own rating of the service's box: 3.0 ("OK"). The rehearsal machines and images were deleted afterwards.

## Stage V2: a company's server made on payment, removed on cancellation

**Where it runs.** On Roundtable's server, which already takes the Stripe webhooks and holds the company accounts.
A provisioner there (its own service account, apart from the web app) does the work; the web app only records "this
company paid for View Cloud" and "this company cancelled".

**The two tokens, kept like Roundtable's secrets** (typed into `roundtable-secrets` on its server, root-owned, never on
the HP or in a repo):
- DigitalOcean: a custom-scoped token with droplet create/read/delete, volume create/read/delete, and tag read only.
  Every droplet it makes carries the tag `view-cloud` and a company id tag; it deletes only droplets with both.
- Cloudflare: a token for one zone (excaliburct.com), DNS edit only. It writes and removes only `*.view` records.

**On payment** (Stripe `checkout.session.completed` for a View Cloud plan, or a Roundtable plan that includes it):
1. A company slug is fixed (`acme`) and checked free.
2. The droplet is made with `user-data.sh`'s output (the HP's View cloud key, or the provisioner's own key, one per
   provisioner), the size from the plan, the volume when the plan's storage needs one.
3. The DNS record is written once the droplet has an address.
4. Over SSH (host key read from the droplet's console output first): `setup.sh`, then `publish.sh` with the newest signed
   release.
5. Secrets piped in, never on a command line: a new maintenance key made for this company (kept in Fleet only), a B2
   application key made for this company's own bucket only (B2's API, with the account's master key kept on Roundtable's
   server like the other secrets), and the backup key's public half.
6. The first backup and its restore test.
7. `--invite-admin` for the email that paid; the code goes to them in the welcome email Roundtable sends.
8. Fleet registration (the install, its address, its maintenance key), then `lock-deploy.sh`.

**On cancellation**: the server goes read-only (nothing new uploaded; everything can still be read and exported) for a
grace period (30 days suggested). A final export is made and kept for the customer (the last off-site backup, plus a
plain zip of their drawings and markups, with a download link valid for 90 days). Then the droplet and its volume are
deleted, the DNS record removed, Fleet's install retired, and the B2 bucket deleted after the export window.

**Storage limit.** Read from the company's Roundtable account (`Accounts.StorageLimit`, one pool shared with Roundtable):
the provisioner writes it into the server's settings (`HYPERVIEW_STORAGE_LIMIT_GB`, to be added), and the server refuses
an upload past it with words saying how to add a pack. It is re-read when a pack is bought.

**Still to build for V2**: the provisioner and its tokens; read-only mode and the final export; the storage limit; the
release workflow's Linux server reaching Fleet's shelf (this branch builds and signs it, `tools/publish.py --linux-server`;
Fleet's recipe must push the `linux-x64-server` part to cloud installs); the money-back window instead of trials.

## View, CAD and Archetype on one server (Creede, 2026-12-09)

One server per company carries all three: View, and the Office Server's `cad` and `archetype` parts, switched on by the
company's signed licence (its `modules` line), exactly as on an office's own server. A part the licence doesn't list
answers 404, as if it weren't there.

| | Self-hosted Office Server | Excalibur's cloud |
|---|---|---|
| View | free | the hosting plan: $149 Team / $299 Office a month, extra people $15, storage $25 per 250 GB |
| Excalibur CAD | $25 a month per company, unlimited users | the same $25, on the same server, under View's hosting plan |
| Archetype | $25 a month per company, unlimited users | the same $25, on the same server, under View's hosting plan |
| Hosting | free (their building, their machine) | included in the plan above; nothing extra per part |

Nothing in the cloud mode or the kit is View-only: CAD's drawings and Archetype's jobs live in the same database and
file store (so the nightly off-site backup and its drill carry them), on the same HTTPS address and port, behind the
same door (`crates/server/tests/in_the_cloud.rs` proves both parts answer when licensed and are absent when not). A
company moving in brings its old CAD or Archetype server's data folder onto the machine (into
`/var/lib/excalibur-view/move-in/`, as the server's account) and runs `sudo excalibur-view-console --move-cad <folder>`
or `--move-archetype <folder>`, as an office does on its own server (docs/OFFICE-SERVER.md). The Citadel part
(LatCon Estimating's cell) is Windows-only and is not offered in the cloud.

Still to check before the first CAD or Archetype customer in the cloud: Excalibur CAD's and Archetype's own apps reach
the Office Server at its `https://` web address (as View's desktop does, checked by its certificate authority and
signing for no pin), not only at an office address they pin. That is in their repositories.

## What it costs us per company (from the plan, check DigitalOcean's and Backblaze's pages before quoting)

| | Per month |
|---|---|
| Droplet, 2 GB / 1 vCPU / 50 GB disk | $12.00 |
| DigitalOcean daily backups | $3.60 |
| Drawings past the boot disk: a volume, per 100 GB | $10.00 |
| Off-site copy on B2, per TB | about $6-7 (pennies for most companies) |
| Caddy, Let's Encrypt, DNS | $0 |
| **About**, with ~50 GB of drawings | **$16** |
| With 250 GB of drawings on a volume (phase 1) | $30-40 |
| With 250 GB on B2 instead (phase 2) | about $17 |

Against $149 (Team) or $299 (Office) a month.

## Open items

- **A compromised server could delete its own backups**: its B2 key may delete (pruning needs it). Give each company's
  bucket Object Lock, or a key without `deleteFiles` with pruning left to the bucket's lifecycle rules (owner's call:
  a little more storage paid for, against ransomware that reaches the server).
- **The restore drill runs on the server as its account**, so a server already taken over could read the backup key
  while the drill runs. The drill's terminal is cut off from it; running the drill on the HP instead (it needs only the
  bucket's read key and the program) is the stronger way, for V2.
- **Seat installers in the off-site backup**: the server mirrors every platform's View installer from the publisher's
  feed (about 150 MB in the rehearsal), and the backup carries them. They can be fetched again, so V2 can leave them out.
- **A live attack test** of a cloud server on a real public address, before the first customer (the plan's step 1).
  This branch had an independent security review (2026-12-09): no critical or high findings; its two mediums (Caddy's
  settings endpoint open to every account on the machine; a stolen deploy key able to put an older signed release
  back or pin the server on one) and its lows were fixed on the branch, each with a test or a rehearsal step. What it
  left open is in this list.
- Device proofs from a computer reaching the server by its web address are signed for "no certificate pin", because the
  certificate it sees is Caddy's (as with an office's Cloudflare tunnel). The connection is checked by its authority,
  but a proof made for one server could be relayed to another by a server it was tricked into using. Binding proofs to
  the web address is a change to every app (View, CAD, Archetype, the iPad and Android apps).
- An administrator whose only admin computer is lost needs Excalibur to run `--make-admin` on the server: an
  invitation brings their new computer in as an ordinary one, on purpose.
- The ACME certificate from Let's Encrypt was not exercised (the rehearsal used Caddy's local authority).
