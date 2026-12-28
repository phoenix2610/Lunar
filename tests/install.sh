#!/usr/bin/env bash
# Exercise the real installer and XDG MIME tools in an isolated temporary home.
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export HOME="$tmp/home"
export XDG_DATA_HOME="$HOME/data"
export XDG_CONFIG_HOME="$HOME/config"
export XDG_DATA_DIRS="$tmp/system-data"
export XDG_CONFIG_DIRS="$tmp/system-config"
export XDG_CURRENT_DESKTOP=
unset DESKTOP_SESSION
mkdir -p "$XDG_DATA_HOME/applications" "$XDG_CONFIG_HOME" "$XDG_DATA_DIRS" "$XDG_CONFIG_DIRS"
install_dir="$tmp/Lunar folder"
mkdir -p "$install_dir"
cp "$repo/install.sh" "$repo/lunar" "$repo/lunar.svg" "$install_dir/"
# Use a stub launcher to check actual desktop-entry argument decoding without
# opening GTK windows or touching the running desktop.
export LUNAR_TEST_ARGS="$tmp/args"
cat > "$install_dir/lunar" <<'SH'
#!/usr/bin/env bash
printf '%s\n' "$@" > "$LUNAR_TEST_ARGS"
SH
chmod +x "$install_dir/lunar"
# MIME IDs have real local desktop entries.
for app in first second; do
    cat > "$XDG_DATA_HOME/applications/$app.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=$app
Exec=/bin/true
MimeType=inode/directory;
DESKTOP
done
set_default() { xdg-mime default "$1" inode/directory; }
get_default() { xdg-mime query default inode/directory; }
assert_default() {
    [[ "$(get_default)" == "$1" ]] || { printf 'expected %s, got %s\n' "$1" "$(get_default)" >&2; exit 1; }
}
set_default first.desktop
"$install_dir/install.sh"
assert_default lunar.desktop
desktop-file-validate "$XDG_DATA_HOME/applications/lunar.desktop"
mkdir -p "$tmp/target folder"
gio launch "$XDG_DATA_HOME/applications/lunar.desktop" "$tmp/target folder"
for i in {1..50}; do
    [[ -s "$LUNAR_TEST_ARGS" ]] && break
    sleep 0.02
done
[[ "$(cat "$LUNAR_TEST_ARGS")" == "$tmp/target folder" ]]
"$install_dir/install.sh"
"$install_dir/install.sh" --uninstall
assert_default first.desktop
[[ ! -e "$XDG_CONFIG_HOME/lunar/previous-file-manager" ]]
# A fresh installation must remember the new default, not the stale older one.
set_default second.desktop
"$install_dir/install.sh"
"$install_dir/install.sh" --uninstall
assert_default second.desktop
# If the user changes their mind after installation, uninstall must not undo it.
set_default first.desktop
"$install_dir/install.sh"
set_default second.desktop
"$install_dir/install.sh" --uninstall
assert_default second.desktop
"$install_dir/install.sh" --uninstall
assert_default second.desktop
printf 'installer lifecycle tests passed\n'
