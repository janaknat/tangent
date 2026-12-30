#!/usr/bin/env bash
# Builds a signed static APT + RPM package repository suitable for GitHub Pages.
#
# Usage:
#   scripts/build-pkg-repo.sh <packages-dir> <output-dir>
#
# Environment:
#   BASE_URL        Public base URL of the repo (default: https://janaknat.github.io/tangent)
#   TANGENT_REPO    GitHub owner/repo (default: janaknat/tangent)
#   GPG_KEY_ID      Key ID / fingerprint to sign with (default: first secret key in GNUPGHOME)
#   GPG_PASSPHRASE  Optional passphrase for the signing key (empty if passphrase-less)
#   GNUPGHOME       Optional GPG keyring directory
set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "usage: $0 <packages-dir> <output-dir>" >&2
    exit 1
fi

PKG_DIR="$1"
OUT_DIR="$2"
BASE_URL="${BASE_URL:-https://janaknat.github.io/tangent}"
BASE_URL="${BASE_URL%/}"
REPO="${TANGENT_REPO:-janaknat/tangent}"

for cmd in gpg dpkg-scanpackages apt-ftparchive rpm rpmsign createrepo_c gzip; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "missing required tool: $cmd" >&2
        exit 1
    fi
done

KEY_ID="${GPG_KEY_ID:-}"
if [ -z "$KEY_ID" ]; then
    KEY_ID=$(gpg --list-secret-keys --with-colons | awk -F: '$1 == "fpr" { print $10; exit }')
fi
if [ -z "$KEY_ID" ]; then
    echo "no GPG secret key found in ${GNUPGHOME:-$HOME/.gnupg}" >&2
    exit 1
fi

PASS_FILE="$(mktemp)"
REL_TMP="$(mktemp)"
trap 'rm -f "$PASS_FILE" "$REL_TMP"' EXIT
chmod 600 "$PASS_FILE"
printf '%s' "${GPG_PASSPHRASE:-}" > "$PASS_FILE"

gpg_sign() {
    gpg --batch --yes --pinentry-mode loopback \
        --passphrase-file "$PASS_FILE" \
        --local-user "$KEY_ID" \
        --digest-algo SHA256 \
        "$@"
}

rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR/apt/pool/main" "$OUT_DIR/rpm/x86_64" "$OUT_DIR/rpm/aarch64"

# Export ASCII-armored public signing key.
gpg --armor --export "$KEY_ID" > "$OUT_DIR/gpg.asc"
if [ ! -s "$OUT_DIR/gpg.asc" ]; then
    echo "failed to export GPG public key for $KEY_ID" >&2
    exit 1
fi

# --- APT repository ---
shopt -s nullglob
DEBS=("$PKG_DIR"/*.deb)
RPMS=("$PKG_DIR"/*.rpm)
shopt -u nullglob

if [ "${#DEBS[@]}" -eq 0 ]; then
    echo "no .deb packages found in $PKG_DIR" >&2
    exit 1
fi
if [ "${#RPMS[@]}" -eq 0 ]; then
    echo "no .rpm packages found in $PKG_DIR" >&2
    exit 1
fi

cp "${DEBS[@]}" "$OUT_DIR/apt/pool/main/"

for arch in amd64 arm64; do
    mkdir -p "$OUT_DIR/apt/dists/stable/main/binary-${arch}"
    (
        cd "$OUT_DIR/apt"
        dpkg-scanpackages --multiversion --arch "$arch" pool/main \
            > "dists/stable/main/binary-${arch}/Packages"
        gzip -9cn "dists/stable/main/binary-${arch}/Packages" \
            > "dists/stable/main/binary-${arch}/Packages.gz"
    )
done

(
    cd "$OUT_DIR/apt/dists/stable"
    apt-ftparchive \
        -o APT::FTPArchive::Release::Origin="tangent" \
        -o APT::FTPArchive::Release::Label="tangent" \
        -o APT::FTPArchive::Release::Suite="stable" \
        -o APT::FTPArchive::Release::Codename="stable" \
        -o APT::FTPArchive::Release::Architectures="amd64 arm64" \
        -o APT::FTPArchive::Release::Components="main" \
        -o APT::FTPArchive::Release::Description="Tangent APT repository" \
        release . > "$REL_TMP"
    mv "$REL_TMP" Release
    gpg_sign --armor --detach-sign --output Release.gpg Release
    gpg_sign --clearsign --output InRelease Release
)

# --- RPM repository ---
GPG_BIN="$(command -v gpg)"
GPG_HOME_DIR="${GNUPGHOME:-$HOME/.gnupg}"

for rpm_src in "${RPMS[@]}"; do
    arch="$(rpm -qp --qf '%{ARCH}' "$rpm_src" 2>/dev/null || true)"
    case "$arch" in
        x86_64|aarch64) ;;
        *)
            echo "unsupported RPM architecture '$arch' for $rpm_src" >&2
            exit 1
            ;;
    esac
    dst="$OUT_DIR/rpm/${arch}/$(basename "$rpm_src")"
    cp "$rpm_src" "$dst"
    rpmsign \
        --define "%_signature gpg" \
        --define "%_gpg_path ${GPG_HOME_DIR}" \
        --define "%_gpg_name ${KEY_ID}" \
        --define "%_gpg_digest_algo sha256" \
        --define "%__gpg ${GPG_BIN}" \
        --define "%__gpg_sign_cmd %{__gpg} --batch --no-verbose --no-armor --pinentry-mode loopback --passphrase-file ${PASS_FILE} --no-secmem-warning -u \"%{_gpg_name}\" -sbo %{__signature_filename} --digest-algo sha256 %{__plaintext_filename}" \
        --addsign "$dst"
done

for arch in x86_64 aarch64; do
    createrepo_c "$OUT_DIR/rpm/${arch}"
    gpg_sign --armor --detach-sign \
        --output "$OUT_DIR/rpm/${arch}/repodata/repomd.xml.asc" \
        "$OUT_DIR/rpm/${arch}/repodata/repomd.xml"
done

cat > "$OUT_DIR/rpm/tangent.repo" <<EOF
[tangent]
name=Tangent
baseurl=${BASE_URL}/rpm/\$basearch
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=${BASE_URL}/gpg.asc
EOF

# --- Static landing page ---
cat > "$OUT_DIR/index.html" <<EOF
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Tangent Package Repository</title>
  <style>
    :root { color-scheme: light dark; }
    body { font-family: system-ui, -apple-system, sans-serif; max-width: 780px; margin: 2.5rem auto; padding: 0 1.25rem; line-height: 1.55; }
    pre { overflow-x: auto; padding: 0.85rem 1rem; border-radius: 6px; background: rgba(127, 127, 127, 0.14); }
    code { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.92em; }
    h1 { margin-bottom: 0.25rem; }
    .sub { opacity: 0.75; margin-top: 0; }
  </style>
</head>
<body>
  <h1>Tangent Packages</h1>
  <p class="sub">Official APT &amp; RPM package repository for <a href="https://github.com/${REPO}">${REPO}</a>.</p>

  <h2>Debian / Ubuntu (APT)</h2>
  <pre><code>curl -fsSL ${BASE_URL}/gpg.asc | sudo gpg --dearmor -o /usr/share/keyrings/tangent.gpg
echo "deb [signed-by=/usr/share/keyrings/tangent.gpg] ${BASE_URL}/apt stable main" | sudo tee /etc/apt/sources.list.d/tangent.list
sudo apt update &amp;&amp; sudo apt install tangent</code></pre>

  <h2>Fedora / RHEL / Rocky / Alma (DNF)</h2>
  <pre><code>sudo curl -fsSL ${BASE_URL}/rpm/tangent.repo -o /etc/yum.repos.d/tangent.repo
sudo dnf install tangent</code></pre>

  <h2>macOS / Linux (Homebrew)</h2>
  <pre><code>brew install janaknat/tap/tangent</code></pre>

  <p>Public GPG key: <a href="${BASE_URL}/gpg.asc"><code>gpg.asc</code></a> · RPM repo file: <a href="${BASE_URL}/rpm/tangent.repo"><code>rpm/tangent.repo</code></a></p>
</body>
</html>
EOF

echo "Built signed APT + RPM repository in $OUT_DIR (key $KEY_ID)"
