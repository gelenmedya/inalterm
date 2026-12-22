#!/bin/zsh
# Builds the Rust core (crates/inal-mobile, release) for the simulator and the device, writes its Swift bindings to
# Generated/ and generates the Xcode project.
set -e
cd "${0:A:h}"
root=../..
for t in aarch64-apple-ios-sim aarch64-apple-ios; do
  (cd $root && cargo build -p inal-mobile --lib --release --target $t)
done
rm -rf Generated && mkdir Generated
(cd $root && cargo run -q -p inal-mobile --features bindgen --bin uniffi-bindgen -- generate \
  --library target/aarch64-apple-ios-sim/release/libinal_mobile.a --language swift --out-dir apps/ios/Generated)
mv Generated/inal_mobileFFI.modulemap Generated/module.modulemap
xcodegen generate --quiet
echo "ready: Inalterm.xcodeproj"
