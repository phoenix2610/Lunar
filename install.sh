#!/usr/bin/env bash
set -euo pipefail

HERE="$(dirname "$(readlink -f "$0")")"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
CONF="${XDG_CONFIG_HOME:-$HOME/.config}"
APPS="$DATA/applications"
DBUS="$DATA/dbus-1/services"
BIN="$HOME/.local/bin"
STATE="$CONF/lunar/previous-file-manager"

# --- lunar as the file picker (--picker / --no-picker) -----------------------------------------
# xdg-desktop-portal sends every app's "open/save a file" dialog to one backend. These steps make
# lunar that backend for FileChooser only; lunar shows its own picker to the programs listed in
# "picker_apps" in ~/.config/lunar.json (Brave, Chrome, Chromium, VS Code, Antigravity) and hands
# every other request to the GTK dialog unchanged. Everything lives in your home folder.
PORTALS="$DATA/xdg-desktop-portal/portals"
DROPIN="$CONF/systemd/user/xdg-desktop-portal.service.d/lunar-picker.conf"
DESK="$(printf '%s' "${XDG_CURRENT_DESKTOP:-hyprland}" | cut -d: -f1 | tr '[:upper:]' '[:lower:]')"
PSERVICE="$DBUS/org.freedesktop.impl.portal.desktop.lunar.service"

restart_portal() {
    systemctl --user daemon-reload
    systemctl --user restart xdg-desktop-portal.service 2>/dev/null || true
}

# Earlier versions wrote the routing to ~/.config/xdg-desktop-portal, which the portal ignores once
# XDG_DESKTOP_PORTAL_DIR is set. Put back whatever was there before.
undo_old_conf() {
    local f
    for f in "$CONF/xdg-desktop-portal/$DESK-portals.conf" "$CONF/xdg-desktop-portal/portals.conf"; do
        if [[ -f "$f.lunar-made" ]]; then
            rm -f "$f" "$f.lunar-made"
        elif [[ -f "$f.lunar-bak" ]]; then
            mv "$f.lunar-bak" "$f"
        elif [[ -f "$f" ]]; then
            sed -i '/^org\.freedesktop\.impl\.portal\.FileChooser=lunar$/d' "$f"
        fi
    done
    rmdir "$CONF/xdg-desktop-portal" 2>/dev/null || true
}

if [[ "${1:-}" == "--picker" ]]; then
    undo_old_conf
    mkdir -p "$PORTALS" "$(dirname "$DROPIN")" "$DBUS"
    # With XDG_DESKTOP_PORTAL_DIR set, the portal reads backends AND its config from that one
    # folder only: the system's backends, plus lunar's.
    for f in /usr/share/xdg-desktop-portal/portals/*.portal; do
        ln -sf "$f" "$PORTALS/"
    done
    printf '[portal]\nDBusName=org.freedesktop.impl.portal.desktop.lunar\nInterfaces=org.freedesktop.impl.portal.FileChooser;\nUseIn=%s;\n' "$DESK" \
        > "$PORTALS/lunar.portal"
    printf '[Service]\nEnvironment=XDG_DESKTOP_PORTAL_DIR=%s\n' "$PORTALS" > "$DROPIN"
    printf '[D-BUS Service]\nName=org.freedesktop.impl.portal.desktop.lunar\nExec=%s/lunar --service\n' "$HERE" > "$PSERVICE"
    # Route FileChooser to lunar; keep everything else as the desktop had it (your own config first).
    base=""
    for f in "$CONF/xdg-desktop-portal/$DESK-portals.conf" "/usr/share/xdg-desktop-portal/$DESK-portals.conf"; do
        [[ -f "$f" ]] && { base="$f"; break; }
    done
    conf="$PORTALS/$DESK-portals.conf"
    if [[ -n "$base" ]]; then cp "$base" "$conf"; else printf '[preferred]\ndefault=gtk\n' > "$conf"; fi
    [[ -z "$(tail -c1 "$conf")" ]] || echo >> "$conf"
    sed -i '/^org\.freedesktop\.impl\.portal\.FileChooser=/d' "$conf"
    grep -q '^\[preferred\]' "$conf" || printf '[preferred]\n' >> "$conf"
    sed -i '/^\[preferred\]/a org.freedesktop.impl.portal.FileChooser=lunar' "$conf"
    # At login the portal can start before the compositor has told systemd which desktop this is;
    # it then skips $DESK-portals.conf and reads plain portals.conf. Same routing there.
    cp "$conf" "$PORTALS/portals.conf"
    restart_portal
    echo "lunar now answers file dialogs for: $(python3 -c 'import json,sys
try: print(", ".join(json.load(open(sys.argv[1])).get("picker_apps") or []) or "the default apps")
except Exception: print("Brave, Chrome, Chromium, VS Code, Antigravity")' "$CONF/lunar.json" 2>/dev/null)"
    echo "  every other app keeps the GTK dialog. Restart an app that was already open if its"
    echo "  first dialog still looks old. Undo with: $0 --no-picker"
    exit 0
fi

if [[ "${1:-}" == "--no-picker" ]]; then
    rm -f "$DROPIN" "$PSERVICE" "$PORTALS/lunar.portal" "$PORTALS/$DESK-portals.conf" "$PORTALS/portals.conf"
    find "$PORTALS" -maxdepth 1 -type l -name '*.portal' -delete 2>/dev/null || true
    rmdir "$PORTALS" 2>/dev/null || true
    undo_old_conf
    restart_portal
    echo "File dialogs are back to the system default."
    exit 0
fi

if [[ "${1:-}" == "--uninstall" ]]; then
    [[ -e "$PORTALS/lunar.portal" ]] && "$0" --no-picker >/dev/null
    prev="$(cat "$STATE" 2>/dev/null || true)"
    current="$(xdg-mime query default inode/directory 2>/dev/null || true)"
    # Respect a default the user selected after installing Lunar.
    if [[ "$current" == "lunar.desktop" && -n "$prev" && "$prev" != "lunar.desktop" ]]; then
        xdg-mime default "$prev" inode/directory
    fi
    rm -f "$DBUS/org.freedesktop.FileManager1.service" "$APPS/lunar.desktop" "$BIN/lunar" "$STATE"
    update-desktop-database "$APPS" 2>/dev/null || true
    current="$(xdg-mime query default inode/directory 2>/dev/null || true)"
    echo "lunar is no longer the file manager — folders open with ${current:-the system default} again."
    echo "(Quit lunar's background service if it is running: it exits when its last window closes.)"
    exit 0
fi

mkdir -p "$APPS" "$DBUS" "$BIN" "$(dirname "$STATE")"
chmod +x "$HERE/lunar"

prev="$(xdg-mime query default inode/directory 2>/dev/null || true)"
if [[ "$prev" != "lunar.desktop" ]]; then
    printf '%s\n' "$prev" > "$STATE"
fi

desktop_exec_path() {
    local value="$1"
    # Keep simple paths unquoted for xdg-utils versions which look up the
    # executable by splitting Exec on whitespace.
    if [[ "$value" =~ ^[-a-zA-Z0-9_./]+$ ]]; then
        printf '%s' "$value"
        return
    fi
    value="${value//\\/\\\\}"
    value="${value//\"/\\\"}"
    value="${value//\$/\\\$}"
    value="${value//\`/\\\`}"
    value="${value//%/%%}"
    value="${value//\\/\\\\}"
    printf '"%s"' "$value"
}
exec_path="$(desktop_exec_path "$BIN/lunar")"

desktop() {
cat <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=lunar
GenericName=File Manager
Comment=Holographic file manager with a native terminal
Exec=$exec_path %U
Icon=$HERE/lunar.svg
Terminal=false
Categories=Utility;FileTools;FileManager;GTK;
MimeType=inode/directory;
Keywords=files;filemanager;folder;hud;lunar;terminal;
StartupNotify=true
StartupWMClass=lunar
Actions=new-window;

[Desktop Action new-window]
Name=New Window
Exec=$exec_path
EOF
}
desktop > "$APPS/lunar.desktop"
desktop > "$HERE/lunar.desktop"

dbus_path="$BIN/lunar"
dbus_path="${dbus_path//\'/\'\\\'\'}"
printf "[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec='%s' --service\n" "$dbus_path" \
    > "$DBUS/org.freedesktop.FileManager1.service"

ln -sf "$HERE/lunar" "$BIN/lunar"
update-desktop-database "$APPS" 2>/dev/null || true
xdg-mime default lunar.desktop inode/directory

echo "lunar is now the default file manager."
echo "  folders open with : $(xdg-mime query default inode/directory)"
echo "  'Show in folder'  : org.freedesktop.FileManager1 → $DBUS/org.freedesktop.FileManager1.service"
owner="$(busctl --user status org.freedesktop.FileManager1 2>/dev/null | sed -n 's/^Comm=//p' || true)"
if [[ -n "$owner" && "$owner" != "lunar" ]]; then
    echo
    echo "  note: '$owner' is running and still holds org.freedesktop.FileManager1."
    echo "        'Show in folder' switches to lunar once it exits (e.g. '$owner -q') or at next login."
fi
