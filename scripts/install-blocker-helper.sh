#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HELPER_SRC="${SCRIPT_DIR}/tether-hosts-helper"
HELPER_DST="/usr/local/bin/tether-hosts-helper"
SUDOERS_DST="/etc/sudoers.d/tether-blocker"
TARGET_USER="${SUDO_USER:-$USER}"

if [[ ! -f "${HELPER_SRC}" ]]; then
    echo "error: missing helper at ${HELPER_SRC}" >&2
    exit 1
fi

echo "Installing Tether website blocker helper for user '${TARGET_USER}'..."
sudo install -o root -g root -m 0755 "${HELPER_SRC}" "${HELPER_DST}"

TMP_SUDOERS="$(mktemp)"
trap 'rm -f "${TMP_SUDOERS}"' EXIT
cat > "${TMP_SUDOERS}" <<EOF
# Allow ${TARGET_USER} to toggle Tether's fenced /etc/hosts focus block without a password prompt.
${TARGET_USER} ALL=(root) NOPASSWD: ${HELPER_DST}
EOF

sudo visudo -cf "${TMP_SUDOERS}"
sudo install -o root -g root -m 0440 "${TMP_SUDOERS}" "${SUDOERS_DST}"

echo "Verifying passwordless helper status..."
sudo -n "${HELPER_DST}" status
echo "Done! Tether Focus website blocking is ready."
