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
GPG_WRAPPER="$(mktemp)"
trap 'rm -f "$PASS_FILE" "$REL_TMP" "$GPG_WRAPPER"' EXIT
chmod 600 "$PASS_FILE"
printf '%s' "${GPG_PASSPHRASE:-}" > "$PASS_FILE"

GPG_BIN="$(command -v gpg)"
cat > "$GPG_WRAPPER" <<EOF
#!/usr/bin/env bash
exec "${GPG_BIN}" --batch --yes --pinentry-mode loopback --passphrase-file "${PASS_FILE}" "\$@"
EOF
chmod 700 "$GPG_WRAPPER"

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
        --define "%__gpg ${GPG_WRAPPER}" \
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
    .code-box { position: relative; margin: 0.75rem 0 1.25rem; }
    pre { overflow-x: auto; margin: 0; padding: 0.85rem 3rem 0.85rem 1rem; border-radius: 6px; background: rgba(127, 127, 127, 0.14); }
    code { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 0.92em; }
    .copy-btn {
      position: absolute; top: 0.45rem; right: 0.45rem;
      display: inline-flex; align-items: center; justify-content: center;
      width: 2rem; height: 2rem; padding: 0;
      border: 1px solid rgba(127, 127, 127, 0.3); border-radius: 5px;
      background: rgba(127, 127, 127, 0.12); color: inherit; cursor: pointer;
      opacity: 0.75; transition: opacity 0.15s, border-color 0.15s, color 0.15s;
    }
    .copy-btn:hover, .copy-btn:focus-visible { opacity: 1; border-color: rgba(127, 127, 127, 0.6); }
    .copy-btn.copied { opacity: 1; color: #22c55e; border-color: #22c55e; }
    .copy-btn .icon-check { display: none; }
    .copy-btn.copied .icon-copy { display: none; }
    .copy-btn.copied .icon-check { display: block; }
    h1 { margin-bottom: 0.25rem; }
    .sub { opacity: 0.75; margin-top: 0; }
  </style>
</head>
<body>
  <h1>Tangent Packages</h1>
  <p class="sub">Official APT &amp; RPM package repository for <a href="https://github.com/${REPO}">${REPO}</a>.</p>

  <h2>Debian / Ubuntu (APT)</h2>
  <div class="code-box">
    <pre><code>curl -fsSL ${BASE_URL}/gpg.asc | sudo gpg --dearmor -o /usr/share/keyrings/tangent.gpg
echo "deb [signed-by=/usr/share/keyrings/tangent.gpg] ${BASE_URL}/apt stable main" | sudo tee /etc/apt/sources.list.d/tangent.list
sudo apt update &amp;&amp; sudo apt install tangent</code></pre>
    <button type="button" class="copy-btn" aria-label="Copy APT install commands" title="Copy">
      <svg class="icon-copy" width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M0 6.75C0 5.784.784 5 1.75 5h1.5a.75.75 0 0 1 0 1.5h-1.5a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-1.5a.75.75 0 0 1 1.5 0v1.5A1.75 1.75 0 0 1 9.25 16h-7.5A1.75 1.75 0 0 1 0 14.25Z"/><path d="M5 1.75C5 .784 5.784 0 6.75 0h7.5C15.216 0 16 .784 16 1.75v7.5A1.75 1.75 0 0 1 14.25 11h-7.5A1.75 1.75 0 0 1 5 9.25Zm1.75-.25a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-7.5a.25.25 0 0 0-.25-.25Z"/></svg>
      <svg class="icon-check" width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M13.78 4.22a.75.75 0 0 1 0 1.06l-7.25 7.25a.75.75 0 0 1-1.06 0L2.22 9.28a.751.751 0 0 1 .018-1.042.751.751 0 0 1 1.042-.018L6 10.94l6.72-6.72a.75.75 0 0 1 1.06 0Z"/></svg>
    </button>
  </div>

  <h2>Fedora / RHEL / Rocky / Alma (DNF)</h2>
  <div class="code-box">
    <pre><code>sudo curl -fsSL ${BASE_URL}/rpm/tangent.repo -o /etc/yum.repos.d/tangent.repo
sudo dnf install tangent</code></pre>
    <button type="button" class="copy-btn" aria-label="Copy DNF install commands" title="Copy">
      <svg class="icon-copy" width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M0 6.75C0 5.784.784 5 1.75 5h1.5a.75.75 0 0 1 0 1.5h-1.5a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-1.5a.75.75 0 0 1 1.5 0v1.5A1.75 1.75 0 0 1 9.25 16h-7.5A1.75 1.75 0 0 1 0 14.25Z"/><path d="M5 1.75C5 .784 5.784 0 6.75 0h7.5C15.216 0 16 .784 16 1.75v7.5A1.75 1.75 0 0 1 14.25 11h-7.5A1.75 1.75 0 0 1 5 9.25Zm1.75-.25a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-7.5a.25.25 0 0 0-.25-.25Z"/></svg>
      <svg class="icon-check" width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M13.78 4.22a.75.75 0 0 1 0 1.06l-7.25 7.25a.75.75 0 0 1-1.06 0L2.22 9.28a.751.751 0 0 1 .018-1.042.751.751 0 0 1 1.042-.018L6 10.94l6.72-6.72a.75.75 0 0 1 1.06 0Z"/></svg>
    </button>
  </div>

  <h2>macOS / Linux (Homebrew)</h2>
  <div class="code-box">
    <pre><code>brew install janaknat/tap/tangent</code></pre>
    <button type="button" class="copy-btn" aria-label="Copy Homebrew install command" title="Copy">
      <svg class="icon-copy" width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M0 6.75C0 5.784.784 5 1.75 5h1.5a.75.75 0 0 1 0 1.5h-1.5a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-1.5a.75.75 0 0 1 1.5 0v1.5A1.75 1.75 0 0 1 9.25 16h-7.5A1.75 1.75 0 0 1 0 14.25Z"/><path d="M5 1.75C5 .784 5.784 0 6.75 0h7.5C15.216 0 16 .784 16 1.75v7.5A1.75 1.75 0 0 1 14.25 11h-7.5A1.75 1.75 0 0 1 5 9.25Zm1.75-.25a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-7.5a.25.25 0 0 0-.25-.25Z"/></svg>
      <svg class="icon-check" width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M13.78 4.22a.75.75 0 0 1 0 1.06l-7.25 7.25a.75.75 0 0 1-1.06 0L2.22 9.28a.751.751 0 0 1 .018-1.042.751.751 0 0 1 1.042-.018L6 10.94l6.72-6.72a.75.75 0 0 1 1.06 0Z"/></svg>
    </button>
  </div>

  <h2>From source (Cargo)</h2>
  <div class="code-box">
    <pre><code>cargo install --locked --git https://github.com/${REPO}</code></pre>
    <button type="button" class="copy-btn" aria-label="Copy Cargo install command" title="Copy">
      <svg class="icon-copy" width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M0 6.75C0 5.784.784 5 1.75 5h1.5a.75.75 0 0 1 0 1.5h-1.5a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-1.5a.75.75 0 0 1 1.5 0v1.5A1.75 1.75 0 0 1 9.25 16h-7.5A1.75 1.75 0 0 1 0 14.25Z"/><path d="M5 1.75C5 .784 5.784 0 6.75 0h7.5C15.216 0 16 .784 16 1.75v7.5A1.75 1.75 0 0 1 14.25 11h-7.5A1.75 1.75 0 0 1 5 9.25Zm1.75-.25a.25.25 0 0 0-.25.25v7.5c0 .138.112.25.25.25h7.5a.25.25 0 0 0 .25-.25v-7.5a.25.25 0 0 0-.25-.25Z"/></svg>
      <svg class="icon-check" width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true"><path d="M13.78 4.22a.75.75 0 0 1 0 1.06l-7.25 7.25a.75.75 0 0 1-1.06 0L2.22 9.28a.751.751 0 0 1 .018-1.042.751.751 0 0 1 1.042-.018L6 10.94l6.72-6.72a.75.75 0 0 1 1.06 0Z"/></svg>
    </button>
  </div>

  <p>Public GPG key: <a href="${BASE_URL}/gpg.asc"><code>gpg.asc</code></a> · RPM repo file: <a href="${BASE_URL}/rpm/tangent.repo"><code>rpm/tangent.repo</code></a></p>

  <script>
    document.querySelectorAll('.copy-btn').forEach(function (btn) {
      btn.addEventListener('click', function () {
        var code = btn.parentElement.querySelector('code').textContent;
        var done = function () {
          btn.classList.add('copied');
          btn.setAttribute('title', 'Copied!');
          clearTimeout(btn._t);
          btn._t = setTimeout(function () {
            btn.classList.remove('copied');
            btn.setAttribute('title', 'Copy');
          }, 1500);
        };
        if (navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(code).then(done);
        } else {
          var ta = document.createElement('textarea');
          ta.value = code;
          document.body.appendChild(ta);
          ta.select();
          document.execCommand('copy');
          document.body.removeChild(ta);
          done();
        }
      });
    });
  </script>
</body>
</html>
EOF

echo "Built signed APT + RPM repository in $OUT_DIR (key $KEY_ID)"
