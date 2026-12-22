# inalterm for Android

Kotlin + Jetpack Compose app on the shared Rust core (`crates/inal-mobile`). The terminal is drawn by the core's wgpu
renderer (Vulkan, GLES as the fallback) into a `SurfaceView`; everything else is Compose with a glass look.

Minimum Android 10 (API 29), target 35, application id `com.inalterm.remote`.

## Build

Needs the Android SDK (platform 35, NDK 27.1.12297006), JDK 17, Rust with the `aarch64-linux-android` and
`x86_64-linux-android` targets and `cargo install cargo-ndk`. `local.properties` (not committed) names the SDK
(`sdk.dir=…`) when `ANDROID_HOME` is not set.

```
cd apps/android
./gradlew :app:assembleDebug                      # both ABIs (arm64-v8a, x86_64)
./gradlew -PrustAbis=x86_64 :app:assembleDebug    # emulator only: a quicker loop
./gradlew :app:assembleRelease                    # minified; signed with the debug key until a release key exists
```

Gradle builds the core first (`buildRustCore`: `cargo ndk … rustc -p inal-mobile --crate-type cdylib`) and then the
Kotlin bindings (`generateBindings`: UniFFI, from the built library). Both are build outputs under `app/build/`
(nothing generated is committed). The APK is `app/build/outputs/apk/<type>/`.

## Trying it without a real computer

`cargo run -p inal-mobile --example test_pc` (Windows, macOS or Linux) is a stand-in computer: PIN 1234, pairing
accepted by itself, the link in `inal-test-pc/link.txt` of the temp folder. On an emulator:

```
adb shell am start -a android.intent.action.VIEW -d "<the link>" com.inalterm.remote
# debug builds: open the paired computer, sign in, open its first terminal
adb shell am start -n com.inalterm.remote/.MainActivity --es inal_computer 1 --es inal_pin 1234 --es inal_open 1
# debug builds: commit text through the keyboard's input connection (adb's `input text` cannot type non-ASCII)
adb shell am broadcast -a com.inalterm.remote.DEBUG_COMMIT --es text "çğıöşü"
```

## On a phone

Enable Developer options › USB debugging, connect, `adb install -r app/build/outputs/apk/debug/app-debug.apk`.
The computer and the phone need internet (the n0 relay) or the same Wi-Fi.
