#!/usr/bin/env bash
# Headless Wayland end-to-end test: sway (wlroots headless backend), the real
# daemon, data-control copies, and a test client that pastes on Ctrl+V:
#   - `ctl show`, virtual-keyboard V taps, modifier release pastes the third-newest;
#   - repeated `ctl show` with the modifiers held (Hyprland's bind) steps older,
#     `ctl show --reverse` steps newer, release pastes;
#   - `ctl show` with nothing held stays open (bezel.unheld = sticky) until Return;
#   - Escape cancels; every paste also sets the primary selection (Alacritty's
#     Shift+Insert), and the default info log never contains entry text.
#
# Uses sway from PATH (or $FLYCUT_E2E_SWAY). Without one, on Debian/Ubuntu it
# downloads sway and its libraries into a private prefix without root.
set -euo pipefail

export PATH="/usr/local/cargo/bin:$PATH"
cd "$(dirname "$0")/.."

if [[ -z "${FLYCUT_E2E_SWAY:-}" ]] && ! command -v sway >/dev/null; then
    command -v apt-get >/dev/null || {
        echo "e2e-wayland: install sway (e.g. pacman -S sway) and re-run" >&2
        exit 1
    }
    prefix="${FLYCUT_E2E_PREFIX:-${XDG_CACHE_HOME:-$HOME/.cache}/flycut-rs/e2e-sway}"
    if [[ ! -x "$prefix/root/usr/bin/sway" ]]; then
        mkdir -p "$prefix/lists/partial" "$prefix/archives/partial" "$prefix/debs" "$prefix/root"
        cat >"$prefix/apt.conf" <<EOF
Dir::State "$prefix";
Dir::State::Lists "$prefix/lists";
Dir::State::status "/var/lib/dpkg/status";
Dir::Cache "$prefix";
Dir::Cache::archives "$prefix/archives";
Debug::NoLocking "1";
APT::Sandbox::User "$(id -un)";
EOF
        export APT_CONFIG="$prefix/apt.conf"
        apt-get -qq update
        packages=$(apt-get -s install --no-install-recommends sway | awk '/^Inst/ {print $2}')
        (cd "$prefix/debs" && apt-get -qq download $packages)
        for deb in "$prefix"/debs/*.deb; do dpkg-deb -x "$deb" "$prefix/root"; done
    fi
    export FLYCUT_E2E_SWAY="$prefix/root/usr/bin/sway"
    wlroots=$(find "$prefix/root/usr/lib" -name 'libwlroots*.so*' -print -quit)
    export LD_LIBRARY_PATH="$(dirname "$wlroots")${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi

FLYCUT_E2E_REQUIRE=1 cargo test --test e2e_wayland -- --nocapture
