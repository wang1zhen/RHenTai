#!/bin/sh
# Runs the interface test on a virtual display with software rendering, so it needs neither a
# desktop session nor a graphics card. Set RHENTAI_E2E_SHOTS to a directory to keep screenshots.
set -eu
cd "$(dirname "$0")/.."
unset WAYLAND_DISPLAY
for icd in /usr/share/vulkan/icd.d/lvp_icd*.json; do
    [ -e "$icd" ] && export VK_ICD_FILENAMES="$icd"
done
exec xvfb-run -a -s "-screen 0 1280x860x24" cargo test -p rhentai --features e2e --test e2e "$@"
