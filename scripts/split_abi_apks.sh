#!/usr/bin/env bash
# Per-ABI APKs from the universal unsigned release APK (#769): each is the
# universal APK without the other ABI's native libraries, aligned and signed
# the same way as the universal one. The universal APK and the AAB stay as
# they are, and Gradle builds nothing new, so F-Droid's build and the
# reproducible-build check are unchanged.
#
# Usage: split_abi_apks.sh <unsigned.apk> <out-prefix> <keystore>
#   writes <out-prefix>-arm64-v8a.apk and <out-prefix>-x86_64.apk.
# The passwords and alias come from the environment, never the command line:
#   ANDROID_KEYSTORE_PASSWORD, ANDROID_KEY_ALIAS, ANDROID_KEY_PASSWORD,
#   and BT, the build-tools directory (zipalign, apksigner).
set -euo pipefail

unsigned="$1"
prefix="$2"
ks="$3"
abis=(arm64-v8a x86_64)
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

for abi in "${abis[@]}"; do
  cp "$unsigned" "$work/abi.apk"
  for other in "${abis[@]}"; do
    if [ "$other" != "$abi" ]; then
      zip -q -d "$work/abi.apk" "lib/$other/*"
    fi
  done
  # This ABI's libraries must still be there.
  if ! unzip -l "$work/abi.apk" | grep -q " lib/$abi/"; then
    echo "split_abi_apks: no lib/$abi in $unsigned" >&2
    exit 1
  fi
  "$BT/zipalign" -f -p 4 "$work/abi.apk" "$work/aligned.apk"
  "$BT/apksigner" sign --ks "$ks" --ks-pass env:ANDROID_KEYSTORE_PASSWORD \
    --ks-key-alias "$ANDROID_KEY_ALIAS" --key-pass env:ANDROID_KEY_PASSWORD \
    --out "$prefix-$abi.apk" "$work/aligned.apk"
  rm -f "$prefix-$abi.apk.idsig" "$work/abi.apk" "$work/aligned.apk"
  "$BT/apksigner" verify "$prefix-$abi.apk"
  echo "$prefix-$abi.apk: $(stat -c %s "$prefix-$abi.apk") B"
done
