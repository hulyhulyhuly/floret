#!/bin/sh
# Installs Floret from the folder this script is in, for the current user.
# See usage() below.

set -eu

app_id=dev.floret.Floret

usage() {
    cat <<'EOF'
Usage: install.sh [--prefix DIR] [--uninstall]

Installs Floret for the current user, without root rights.

Options:
  --prefix DIR  Install below DIR instead of ~/.local
  --uninstall   Remove Floret from there; notes and settings are kept
  -h, --help    Show this help
EOF
}

fail() {
    echo "install.sh: $*" >&2
    exit 1
}

# Whether a process runs the program at $1.
is_running() {
    for exe in /proc/[0-9]*/exe; do
        if [ "$(readlink "$exe" 2>/dev/null)" = "$1" ]; then
            return 0
        fi
    done
    return 1
}

# Lets a running Floret save everything first. Versions before 1.0 do not know
# --quit; they keep running on the old file until they are quit by hand.
quit_floret() {
    if [ -x "$bin/floret" ] && is_running "$bin/floret"; then
        "$bin/floret" --quit >/dev/null 2>&1 ||
            echo "Floret is still running. Please quit it and start it again." >&2
    fi
}

# Puts the file $2 at $3 with the mode $1. Renaming it into place also works
# while the old one is a running program, and never leaves half a file.
put() {
    mkdir -p "$(dirname "$3")"
    cp "$2" "$3.new.$$"
    chmod "$1" "$3.new.$$"
    mv -f "$3.new.$$" "$3"
}

# Menu entries and icons also show up without these, only later on some desktops.
refresh_desktop() {
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q "$share/applications" 2>/dev/null || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -t -f "$share/icons/hicolor" 2>/dev/null || true
    fi
}

install_floret() {
    from=$(cd "$(dirname "$0")" && pwd)
    if [ ! -f "$from/bin/floret" ] || [ ! -f "$from/bin/floret-cli" ]; then
        fail "bin/floret and bin/floret-cli are not next to this script; run it from the unpacked Floret package"
    fi
    quit_floret

    put 755 "$from/bin/floret" "$bin/floret"
    put 755 "$from/bin/floret-cli" "$bin/floret-cli"
    put 644 "$from/share/icons/hicolor/512x512/apps/$app_id.png" "$icon"
    for file in "$from/share/doc/floret"/*; do
        put 644 "$file" "$doc/${file##*/}"
    done
    # For uninstalling once the package is gone.
    put 755 "$from/install.sh" "$doc/install.sh"

    # Desktops do not always have ~/.local/bin on their PATH, so the entry gets
    # the full path. In quotes, only the characters refused below are special.
    entry=$(mktemp)
    while IFS= read -r line; do
        case $line in
            Exec=floret*) printf 'Exec="%s"%s\n' "$bin/floret" "${line#Exec=floret}" ;;
            *) printf '%s\n' "$line" ;;
        esac
    done <"$from/share/applications/$app_id.desktop" >"$entry"
    put 644 "$entry" "$desktop"
    rm -f "$entry"

    refresh_desktop
    echo "Floret is installed in $prefix."
}

uninstall_floret() {
    quit_floret
    if [ -x "$bin/floret-cli" ]; then
        # Versions before 1.0 do not know these.
        "$bin/floret-cli" setup mcp remove >/dev/null 2>&1 || true
        "$bin/floret-cli" setup path remove >/dev/null 2>&1 || true
    fi
    # Launch at login, unless it starts another copy of Floret.
    autostart=${XDG_CONFIG_HOME:-$HOME/.config}/autostart/floret.desktop
    if [ -f "$autostart" ] && grep '^Exec=' "$autostart" | grep -qF "$bin/floret"; then
        rm -f "$autostart"
    fi

    rm -f "$bin/floret" "$bin/floret-cli" "$desktop" "$icon"
    # Old programs that an update moved out of the way.
    rm -f "$bin"/floret.old-* "$bin"/floret-cli.old-*
    rm -rf "$doc"
    refresh_desktop
    echo "Floret is removed from $prefix. Your notes and settings are kept."
}

prefix=
action=install
while [ $# -gt 0 ]; do
    case $1 in
        --prefix)
            [ $# -ge 2 ] || fail "--prefix needs a folder"
            prefix=$2
            shift
            ;;
        --prefix=*) prefix=${1#--prefix=} ;;
        --uninstall) action=uninstall ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            fail "unknown option: $1"
            ;;
    esac
    shift
done

if [ -z "$prefix" ]; then
    [ -n "${HOME:-}" ] || fail "HOME is not set; use --prefix"
    prefix=$HOME/.local
fi
case $prefix in
    *[\"\`\$\\%]* | *'
'*) fail "the folder must not contain quotes, backticks, line breaks or any of \$ \\ %" ;;
esac
case $prefix in
    /*) ;;
    *) prefix=$(pwd)/$prefix ;;
esac
# Links resolved, because that is how a running program's path is reported.
if [ -d "$prefix" ]; then
    prefix=$(cd "$prefix" && pwd -P)
fi

bin=$prefix/bin
share=$prefix/share
doc=$share/doc/floret
desktop=$share/applications/$app_id.desktop
icon=$share/icons/hicolor/512x512/apps/$app_id.png

"${action}_floret"
