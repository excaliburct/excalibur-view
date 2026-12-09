#!/usr/bin/env bash
# WHAT: prints deploy/cloud/cloud-init.yaml with the HP's public key put in, for a new company's machine's "User data".
#       Usage: deploy/cloud/user-data.sh ~/.ssh/view_cloud_ed25519.pub > user-data.yaml
#       It reads the public half only (.pub), checks it is one ssh-ed25519 line, and never touches a private key.
# WHY: docs/CLOUD-HOSTING.md; the machine trusts exactly this key from its first boot, and stage V2's provisioner makes every
#      machine with the same command
set -euo pipefail  # WHAT: stop at the first error. WHY: a half-made user-data would make a machine nobody can log in to

pub="${1:-}"  # WHAT: the public key file. WHY: the only key the machine will let in
if [[ -z "$pub" || "$pub" != *.pub || ! -f "$pub" ]]; then  # WHAT: a .pub file that exists. WHY: never a private key by mistake
  echo "Give the HP's public key file (.pub), like: deploy/cloud/user-data.sh ~/.ssh/view_cloud_ed25519.pub" >&2  # WHAT: how to run it. WHY: plain words
  exit 2  # WHAT: refused. WHY: nothing printed
fi
line="$(head -c 600 "$pub" | head -n 1 | tr -d '\r')"  # WHAT: the key's one line, at most 600 bytes. WHY: a public key is one short line
if [[ ! "$line" =~ ^ssh-ed25519\ [A-Za-z0-9+/]{68}\ [A-Za-z0-9@._-]{1,64}$ ]]; then  # WHAT: an Ed25519 public key with a plain comment. WHY: it goes into YAML as it is
  echo "That isn't one ssh-ed25519 public key line with a plain comment. Nothing was printed." >&2  # WHAT: refused. WHY: plain words
  exit 2  # WHAT: refused. WHY: see above
fi
here="$(cd "$(dirname "$0")" && pwd)"  # WHAT: this kit's folder. WHY: cloud-init.yaml sits beside this script
key="${line//\//\\/}"  # WHAT: the line with every / escaped. WHY: sed's replacement uses / as its separator
sed "s/__DEPLOY_KEY__/${key}/" "$here/cloud-init.yaml"  # WHAT: the template with the key in. WHY: printed for the machine's User data
