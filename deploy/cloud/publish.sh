#!/usr/bin/env bash
# WHAT: run on the HP: puts a signed Excalibur View server release on one company's cloud server. It reads the release's own
#       release.json (as published), takes its linux-x64-server part, checks the program file against the size and SHA-256 signed
#       there, writes the exact signed message and its signature beside it, sends the three over SSH as one tar stream into deploy's
#       upload folder, and has root's install script check the signature itself and put it in (sudo excalibur-view-apply-update
#       --publish). Usage:
#         deploy/cloud/publish.sh deploy@acme.view.excaliburct.com release.json ExcaliburView-Server-linux
#       VIEW_CLOUD_SSH_CONFIG may name an ssh config file (the key, a port, a jump host); nothing else about SSH is assumed.
# WHY: docs/CLOUD-HOSTING.md; the first release goes on this way, and only a build the release key signed ever runs on a cloud
#      server: this script checks it, and root checks it again with its own copy of the key
set -euo pipefail  # WHAT: stop at the first error. WHY: a half-sent release must not be put in

dest="${1:-}"; manifest="${2:-}"; program="${3:-}"  # WHAT: where, the release's manifest, the program file. WHY: see above
if [[ ! "$dest" =~ ^deploy@[a-z0-9.-]{1,200}$ || ! -f "$manifest" || ! -f "$program" ]]; then  # WHAT: the three, plain. WHY: they go into commands
  echo "Usage: deploy/cloud/publish.sh deploy@acme.view.excaliburct.com release.json ExcaliburView-Server-linux" >&2  # WHAT: how to run it. WHY: plain words
  exit 2  # WHAT: refused. WHY: nothing was sent
fi
ssh_opts=(-o BatchMode=yes -o ConnectTimeout=20)  # WHAT: never a password prompt, and a time limit. WHY: run by a person or a provisioner alike
if [[ -n "${VIEW_CLOUD_SSH_CONFIG:-}" ]]; then ssh_opts+=(-F "$VIEW_CLOUD_SSH_CONFIG"); fi  # WHAT: the ssh settings file, when given. WHY: the key, port or jump host for this machine
out="$(mktemp -d)"  # WHAT: a private folder for the three files. WHY: sent from here
trap 'rm -rf -- "$out"' EXIT  # WHAT: removed however this ends. WHY: no stray copies

# WHAT: the release's linux-x64-server part checked against the program, and the signed message and signature written. WHY: the bytes
#       written are exactly hub::update::Release::signing_payload, the bytes the release key signed
python3 -I - "$manifest" "$program" "$out" <<'PY'
import base64, hashlib, json, os, re, sys  # WHAT: the standard library only. WHY: nothing to install on the HP
manifest, program, out = sys.argv[1], sys.argv[2], sys.argv[3]  # WHAT: the three paths. WHY: given by the shell above
with open(manifest, encoding="utf-8") as f:
    published = json.load(f)  # WHAT: the release's manifest. WHY: what the release tool signed
parts = [published.get(k) for k in ("app", "server")] + list(published.get("apps", [])) + list(published.get("servers", []))  # WHAT: every part, either shape. WHY: as hub::feed::Published reads them
found = [p for p in parts if isinstance(p, dict) and p.get("platform") == "linux-x64-server"]  # WHAT: the Linux server's part. WHY: the only program a cloud server runs
if not found:
    sys.exit("This release has no linux-x64-server part. Nothing was sent.")  # WHAT: refused. WHY: plain words
part = found[0]  # WHAT: that part. WHY: below
version, channel, size, digest, api = part["version"], part["channel"], int(part["bytes"]), part["digest"].lower(), int(part.get("minimum_api_version", 0))  # WHAT: the signed values. WHY: written below exactly as signed
if not re.fullmatch(r"(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})\.(0|[1-9][0-9]{0,5})", version) or channel not in ("stable", "preview") or not re.fullmatch(r"[0-9a-f]{64}", digest):
    sys.exit("The release's linux-x64-server part doesn't read. Nothing was sent.")  # WHAT: refused. WHY: plain words
data = open(program, "rb").read()  # WHAT: the program. WHY: checked against the signed values
if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
    sys.exit("That program isn't the one this release signed (size or SHA-256 differ). Nothing was sent.")  # WHAT: refused. WHY: the wrong file is caught here, not on the server
signature = bytes.fromhex(part["signature"])  # WHAT: the signature. WHY: Ed25519, 64 bytes
if len(signature) != 64:
    sys.exit("The release's signature isn't readable. Nothing was sent.")  # WHAT: refused. WHY: plain words
message = f"hyperview-release-v1\nversion={version}\nchannel={channel}\nplatform=linux-x64-server\nbytes={size}\ndigest={digest}\nminimum_api_version={api}\n"  # WHAT: exactly Release::signing_payload. WHY: the bytes the key signed
with open(os.path.join(out, "release.msg"), "w", encoding="utf-8", newline="") as f:
    f.write(message)  # WHAT: the message. WHY: root verifies the signature over it
with open(os.path.join(out, "release.sig"), "w", encoding="ascii") as f:
    f.write(base64.b64encode(signature).decode())  # WHAT: the signature, base64. WHY: root decodes it for openssl
with open(os.path.join(out, "program"), "wb") as f:
    f.write(data)  # WHAT: the program. WHY: sent beside them
print(f"Sending Excalibur View server {version}.")  # WHAT: said. WHY: plain words
PY

tar -C "$out" -cf - program release.msg release.sig | ssh "${ssh_opts[@]}" "$dest" 'cd /opt/excalibur-view-upload/server && rm -f program release.msg release.sig && tar -xf - --no-same-owner'  # WHAT: the three files into deploy's upload folder, replacing the last ones. WHY: one stream, no rsync needed on the HP
ssh "${ssh_opts[@]}" "$dest" 'sudo /usr/local/sbin/excalibur-view-apply-update --publish'  # WHAT: root checks the signature itself and puts it in. WHY: its last line says the version is running, or why not
