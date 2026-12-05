#!/bin/bash
# Build and install the native app for the current macOS user.
set -euo pipefail
cd "$(dirname "$0")/.."
target_dir=${CARGO_TARGET_DIR:-target}
profile=${TOKENWHOR_BUILD_PROFILE:-release}
cargo build --locked --target-dir "$target_dir" --profile "$profile" -p tokenwhor-desktop
bin_dir=$profile
if [[ "$profile" == dev ]]; then bin_dir=debug; fi
install_dir=${TOKENWHOR_APPLICATIONS_DIR:-"$HOME/Applications"}
mkdir -p "$install_dir"
stage=$(mktemp -d "$install_dir/.tokenwhor.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/Tokenwhor.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$target_dir/$bin_dir/tokenwhor-desktop" "$app/Contents/MacOS/tokenwhor-desktop"
install -m 644 crates/tokenwhor-desktop/assets/Step.icns "$app/Contents/Resources/Step.icns"
version=$("$app/Contents/MacOS/tokenwhor-desktop" --version | awk '{print $NF}')
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.github.puri-adityakumar.tokenwhor</string>
<key>CFBundleName</key><string>Tokenwhor</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleExecutable</key><string>tokenwhor-desktop</string>
<key>CFBundleIconFile</key><string>Step.icns</string>
<key>CFBundleShortVersionString</key><string>${version%%-*}</string>
<key>CFBundleVersion</key><string>1</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
destination="$install_dir/Tokenwhor.app"
# Swap complete bundles on the same volume so an interruption leaves a
# launchable app at the destination, including when two installs overlap.
/usr/bin/python3 - "$app" "$destination" <<'PY'
import ctypes
import errno
import os
import plistlib
import sys
from pathlib import Path

source, destination = map(Path, sys.argv[1:])
rename = ctypes.CDLL(None, use_errno=True).renamex_np
rename.argtypes = (ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint)
paths = os.fsencode(source), os.fsencode(destination)
RENAME_SWAP, RENAME_EXCL = 2, 4  # Darwin stdio.h

if rename(*paths, RENAME_EXCL) != 0:
    error = ctypes.get_errno()
    if error != errno.EEXIST:
        raise OSError(error, os.strerror(error), destination)
    if destination.is_symlink() or not destination.is_dir():
        sys.exit(f"Another file occupies {destination}")
    with (destination / "Contents/Info.plist").open("rb") as file:
        if plistlib.load(file).get("CFBundleIdentifier") != "com.github.puri-adityakumar.tokenwhor":
            sys.exit(f"Another app occupies {destination}")
    if rename(*paths, RENAME_SWAP) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error), destination)
PY
echo "$destination"
