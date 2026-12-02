#!/usr/bin/env bash
# Makes the self-signed code signing certificate that signs Abajoue's releases,
# and stores it in this repository's GitHub secrets. Run it once, on your Mac:
#
#   scripts/make-signing-cert.sh            # first time
#   scripts/make-signing-cert.sh --replace  # make a new one, on purpose
#
# Why: macOS ties the Accessibility permission to the app's signature (its
# "designated requirement"). Signed ad hoc, that is the hash of one exact
# build, so the permission is forgotten at every update. Signed with one
# certificate, it becomes `identifier "com.alicanyuksel.abajoue" and
# certificate leaf = H"<sha1>"`, the same for every release, so updates keep
# the permission. Nothing has to trust the certificate: macOS only compares its
# fingerprint. (Gatekeeper and notarization are unchanged.)
#
# What it does:
#   1. makes a certificate and its private key in a private temporary folder,
#      and packs them in a .p12 file protected by a random password;
#   2. stores the password as the CODESIGN_CERTIFICATE_PASSWORD secret, then the
#      base64 of the .p12 as CODESIGN_CERTIFICATE, both through stdin so they
#      never show up on a command line or on screen;
#   3. deletes the temporary folder, whatever happens. Nothing is kept on this
#      Mac: the private key only exists in the GitHub secret from now on.
#
# A new certificate is a new identity for macOS: every installed copy has to be
# granted Accessibility once more. So it refuses to run when the secret already
# exists, unless you pass --replace.
#
# Needs the GitHub CLI (`gh`), logged in with the right to manage this
# repository's secrets. Apple's own /usr/bin/openssl (LibreSSL) is called by
# its full path on purpose: a Homebrew OpenSSL 3 found first in PATH would
# encrypt the .p12 differently, and this format is the one tested with
# `security import`, which the release workflow uses.

set -euo pipefail

readonly CERT_NAME="Abajoue self-signed"
readonly CERT_DAYS=3650
readonly CERT_SECRET="CODESIGN_CERTIFICATE"
readonly PASSWORD_SECRET="CODESIGN_CERTIFICATE_PASSWORD"
readonly OPENSSL="/usr/bin/openssl"

die() {
  printf 'Error: %s\n' "$*" >&2
  exit 1
}

usage() {
  printf 'Usage: %s [--replace]\n' "${0##*/}" >&2
  exit 2
}

# Runs a command and shows what it printed only when it fails.
quietly() {
  local output
  if ! output=$("$@" 2>&1); then
    printf '%s\n' "$output" >&2
    return 1
  fi
}

replace=false
for arg in "$@"; do
  case "$arg" in
    --replace) replace=true ;;
    *) usage ;;
  esac
done

# `gh repo view` reads the repository from the current folder: go to the one
# this script lives in, so it works wherever it is called from.
cd "$(dirname "${BASH_SOURCE[0]}")"

command -v gh > /dev/null || die "the GitHub CLI (gh) is not installed: https://cli.github.com"
[ -x "$OPENSSL" ] || die "$OPENSSL not found: this script is meant for macOS"
gh auth status > /dev/null 2>&1 || die "gh is not logged in: run 'gh auth login' first"

repo=$(gh repo view --json nameWithOwner -q .nameWithOwner) || die "cannot tell which GitHub repository this is"
[ -n "$repo" ] || die "cannot tell which GitHub repository this is"

# Taken whole before searching it: grep -q could close the pipe early.
secrets=$(gh secret list --repo "$repo" --json name -q '.[].name') ||
  die "cannot list the secrets of $repo (managing them takes admin rights on it)"
if [ "$replace" = false ] && grep -Fxq "$CERT_SECRET" <<< "$secrets"; then
  cat >&2 << EOF
The $CERT_SECRET secret already exists on $repo, so a certificate is already in use.

Making a new one changes the identity of the app for macOS: every installed copy
of Abajoue loses its Accessibility permission once more, and has to be granted
it again. If that is what you want, run the script again with --replace:

  ${0##*/} --replace
EOF
  exit 1
fi

# Everything secret lives in this folder, readable by this user only, and it is
# deleted on the way out, on success, on error and on Ctrl-C alike.
umask 077
work=$(mktemp -d)
cleanup() {
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

cat > "$work/cert.cnf" << EOF
[req]
distinguished_name = dn
prompt = no
x509_extensions = ext

[dn]
CN = $CERT_NAME

[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF

printf 'Making the certificate...\n'
quietly "$OPENSSL" req -x509 -newkey rsa:3072 -nodes -days "$CERT_DAYS" \
  -config "$work/cert.cnf" -keyout "$work/key.pem" -out "$work/cert.pem" ||
  die "openssl could not make the certificate"

# The password reaches openssl through its environment (-passout env:), never
# through a command line, where any program of the session could read it.
p12_password=$("$OPENSSL" rand -hex 24)
P12_PASSWORD=$p12_password quietly "$OPENSSL" pkcs12 -export -name "$CERT_NAME" \
  -inkey "$work/key.pem" -in "$work/cert.pem" -out "$work/cert.p12" \
  -passout env:P12_PASSWORD ||
  die "openssl could not pack the certificate"

# The fingerprint macOS puts in the designated requirement: the SHA-1 of the
# certificate. openssl prints `SHA1 Fingerprint=AA:BB:...`.
fingerprint=$("$OPENSSL" x509 -in "$work/cert.pem" -noout -fingerprint -sha1)
fingerprint=${fingerprint#*=}
fingerprint=$(printf '%s' "${fingerprint//:/}" | tr '[:lower:]' '[:upper:]')
[[ $fingerprint =~ ^[0-9A-F]{40}$ ]] || die "unexpected fingerprint from openssl"

# `notAfter=Dec  2 12:00:00 2036 GMT`: shown as a date when macOS's date can read it.
expiry=$("$OPENSSL" x509 -in "$work/cert.pem" -noout -enddate)
expiry=${expiry#notAfter=}
expiry_date=$(date -j -f '%b %e %H:%M:%S %Y %Z' "$expiry" '+%Y-%m-%d' 2> /dev/null) || expiry_date=$expiry

# The password goes first: if the second call fails, the old certificate secret
# is still there and the script can simply be run again.
printf 'Storing the secrets on %s...\n' "$repo"
printf '%s' "$p12_password" | gh secret set "$PASSWORD_SECRET" --repo "$repo" > /dev/null ||
  die "could not store $PASSWORD_SECRET"
base64 -i "$work/cert.p12" | gh secret set "$CERT_SECRET" --repo "$repo" > /dev/null ||
  die "could not store $CERT_SECRET: $PASSWORD_SECRET was updated but the certificate was not, so run the script again with the same arguments"

cat << EOF

Certificate: $CERT_NAME
SHA-1:       $fingerprint
Expires:     $expiry_date

The secrets $CERT_SECRET and $PASSWORD_SECRET are set on $repo.
Nothing was kept on this Mac: the temporary files are deleted, and the private
key now only exists in the GitHub secret.

The next release will be signed with this certificate, and its notes will show
the fingerprint above. After installing it, grant Accessibility once more
(remove Abajoue from System Settings › Privacy & Security › Accessibility and
add it again); later updates keep it.
EOF
