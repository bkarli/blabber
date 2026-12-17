# Blabber for Android

Native Android app (Kotlin + Jetpack Compose). Like the iOS app, it talks to
`blabber-core` through the UniFFI bridge in `blabber-ffi`, and it reuses the
iOS app's pixel sprites, icons and sounds (`blabber-ios/Blabber/Resources`).

## Build

Requirements: JDK 17, the Android SDK (platform 35) and NDK, Rust (rustup)
with the Android targets, and cargo-ndk:

```bash
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk
```

1. Build the Rust library and the Kotlin bindings (repeat after any change to
   `blabber-core` or `blabber-ffi`):
   ```bash
   ./scripts/build-android-ffi.sh          # ABIS="arm64-v8a" for phones only
   ```
2. Build and install the app:
   ```bash
   cd blabber-android
   ./gradlew installDebug                  # or assembleRelease
   ```

`local.properties` must point at the SDK (`sdk.dir=/Users/<you>/Library/Android/sdk`).

## Push notifications (optional)

Pushes come from the space relays (`blabber-root` built with `--features push`,
see its README) over Firebase Cloud Messaging.

1. In the Firebase console, create a project and add an Android app with the
   package name `com.tiberobo.blabber`.
2. Download its `google-services.json` into `blabber-android/app/` (it's
   gitignored). Without it the app builds, and Settings → Notifications says
   push is unavailable.
3. For the relay: Project settings → Service accounts → Generate new private
   key, and point `[push.fcm] service_account` at that JSON file.

A push carries only the space and room ids. The app shows "New message in
#room" with the names it saw the last time it was open.

## Notes

- Voice calls use `AudioRecord` / `AudioTrack` with the platform's echo
  canceller, and run a foreground service (microphone) while in a call.
- Background checks (Settings → Background) use WorkManager about every 15
  minutes. The password is kept in `EncryptedSharedPreferences` (Android
  Keystore). App data is excluded from cloud backup.
- Release builds are signed with the debug key until you add your own signing
  config in `app/build.gradle.kts`.
