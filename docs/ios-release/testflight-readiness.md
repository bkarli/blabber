# iOS TestFlight readiness

Assessment of the native iOS app (`blabber-ios/`, branch `ios-test`) against Apple's review rules for **external TestFlight testing**. Written 2026-12-16. Apple changes its rules and pages; re-check the sources before acting on dates or details.

## Verdict

**Not ready for external TestFlight yet.** External testers need Beta App Review, which applies the full App Review Guidelines (betas must be intended for public release). Items 1–3 below would most likely get the build rejected. Most fixes are small; item 1 is real feature work.

**Internal TestFlight works today**: up to 100 members of the App Store Connect team, no review.

## What Apple checks

### TestFlight external testing
- The first build added to an external group goes through Beta App Review. Later builds may skip a full review.
- Test information: a Beta App Description (required), a feedback email, and review notes or sign-in info. Forum reports say a privacy policy URL is asked for too; that's unconfirmed for TestFlight, but required for the App Store.
- Testers can't be paid. Up to 10,000 external testers, and builds expire after 90 days.

### Upload checks
- **SDK:** since 2026-04-28, builds must use Xcode 26 / the iOS 26 SDK. Since 2026-09-09, the deployment target must be iOS 13 or later. One secondary source reports that from April 2027 it will be the iOS 27 SDK and iOS 15 or later.
- **Privacy manifest** (`PrivacyInfo.xcprivacy`): every "required reason API" the binary uses needs a declared reason, or the upload gets an ITMS-91053 warning. Static libraries count, our Rust library included.

  | Category | Example APIs | Reason code |
  |---|---|---|
  | File timestamp | `stat`, `fstat`, `lstat`, `fstatat`, `getattrlist` | C617.1: files inside the app's own container |
  | System boot time | `mach_absolute_time`, `systemUptime` | 35F9.1: elapsed time within the app |
  | Disk space | `statfs`, `statvfs` | E174.1 |
  | User defaults | `UserDefaults` / `@AppStorage` | CA92.1: the app's own defaults |
  | Active keyboards | — | — |

- **Export compliance:** set `ITSAppUsesNonExemptEncryption` in `Info.plist`, or App Store Connect asks on every upload. Standard algorithms that iOS doesn't provide need no documents in App Store Connect. Distribution in France needs a French encryption declaration, or France gets excluded.
- **App icon:** 1024 px, without transparency.

### Guidelines that most often cause rejections
- **1.2 User-generated content:** the app must filter objectionable material, offer a way to report it with a timely response (forum reports say within 24 h), let users block abusive users, and publish contact information. Rejection notes often also ask for terms of use with zero tolerance for objectionable content. Random or anonymous chat isn't allowed at all.
- **2.1 Completeness:** provide a demo account or instructions, and keep the backend running. Reviewers must be able to use every feature. No placeholders, crashes or buttons that do nothing.
- **2.5.4 Background modes:** only for their real purpose (VoIP, audio playback, location, …). Declaring `voip` without VoIP push or CallKit gets rejected.
- **IPv6-only networks:** the app must work on NAT64 networks.
- **5.1.1(i) Privacy policy:** linked in App Store Connect and inside the app, covering the data handled, third parties, and retention and deletion.
- **5.1.1(v) Account deletion:** if users can create an account in the app, they must be able to delete it there too.
- **Permission prompts:** need purpose strings, and should appear when the feature is used.

## Findings

### Likely rejection

1. **Guideline 1.2, user-generated content: missing completely.** There is no filtering, no reporting, no blocking and no contact info. Peer-to-peer can't moderate centrally, but this can be met on the device:
   - **Block:** blocking a user on this device hides their messages and refuses their calls.
   - **Report:** a report action on a message opens an email to the contact address, with the message attached.
   - **Contact:** contact info in Settings.
   - **Terms:** terms of use accepted when the identity is created, with zero tolerance for objectionable content.
2. **Guideline 2.5.4, background modes.** ~~`Info.plist` declared `voip` without CallKit or VoIP push.~~ **Done:** `voip` is commented out in `blabber-ios/Blabber/Info.plist` and marked as possibly needed later for ringing incoming calls (PushKit + CallKit). `audio` (used during calls) and `fetch` (the unread check) are justified.
3. **Guideline 2.1, the reviewer can't test the app alone.** A reviewer starts with an empty app: no space, no other person, nobody to call. The blind relay holds data but can't post messages or join calls. Needed:
   - an invite code in the review notes, for a space that already has content
   - a peer that is always online and can chat and answer calls (a desktop client or a small bot)
   - a note explaining that identities are local and there's no server account

### Upload or compliance problems (quick fixes)

4. **No privacy manifest.** Known so far:
   - UserDefaults (CA92.1): `@AppStorage` in `Views/HomeView.swift` and `Views/SettingsDrawer.swift`.
   - File timestamps (C617.1): Rust's standard library calls `stat`/`fstat`.
   - Possibly a boot-time clock or disk-space functions: among the iOS dependencies, `libc`, `rustix` and `dispatch2` reference such APIs. Whether the final binary actually calls them needs a Mac:
     `nm -u target/aarch64-apple-ios/release/libblabber_ffi.a | grep -E 'stat|statfs|statvfs|getattrlist|mach_absolute_time'`
5. **No encryption declaration.** `ITSAppUsesNonExemptEncryption` is missing. The app uses standard algorithms that iOS doesn't provide: ChaCha20-Poly1305, Argon2 and BLAKE3, plus TLS inside QUIC from iroh. Answer the export questions in App Store Connect once, then set the key (and `ITSEncryptionExportComplianceCode` if App Store Connect issues one). Either file the French declaration or exclude France. This is not legal advice.
6. **No privacy policy.** It should cover:
   - display name and endpoint ID
   - messages and files that are end-to-end encrypted but stored on peers and relays
   - IP addresses visible to peers and to n0's relay and discovery servers
   - the microphone, used only during calls
   - the password kept in the Keychain when background checks are on
   - local deletion through Delete Identity, and that copies held by other peers remain

   Link it in App Store Connect and in Settings.

### Functional risks

7. **iPad is enabled** (`TARGETED_DEVICE_FAMILY = "1,2"`), but the UI was designed for portrait iPhone. Reviewers often test on iPad. Set it to iPhone only for the beta, or test on iPad.
8. **File messages look tappable but do nothing** (`Views/ChatView.swift`, `MessageContentView` `.file` case). Add a share sheet or Quick Look.
9. **IPv6-only (NAT64) networks are untested.** iroh should fall back to its relays. Test with the NAT64 option of macOS Internet Sharing.
10. **The app has never run on a device.** The bridge and the bindings are tested on Linux (`scripts/ios-linux-check.sh`). Untested on iOS:
    - the SwiftUI app
    - `VoiceEngine` (calls, interruptions, audio route changes)
    - the background unread check and the Keychain
    - the badge
11. **More users means more load on infrastructure we don't control.** The app uses n0's public relay and discovery servers by default. Check their terms and limits before inviting many testers, or run our own relay servers.

### Already fine
- Account deletion in the app ("Delete Identity" in the settings drawer).
- Purpose strings for the microphone (`NSMicrophoneUsageDescription`) and local network (`NSLocalNetworkUsageDescription`).
- Permissions are requested in context: the microphone at the first call, the badge when the background-check toggle is switched on.
- The app icon (`icon-1024.png`) is RGB, without transparency.
- No paid features, no tracking or analytics, no third-party login.
- The deployment target is iOS 17. The build needs Xcode 26, which Xcode Cloud provides.
- Debug and screenshot code (`BLABBER_UITEST*`) only activates through environment variables.

## Plan

| Step | Work | Where |
|---|---|---|
| 1 | ~~Remove `voip`~~ (done), add `PrivacyInfo.xcprivacy`, set the encryption key, restrict to iPhone, add a privacy policy and contact link in Settings | can be done on Linux |
| 2 | Safety features: block (per device), report (email), terms at identity creation | can be done on Linux, partly in core |
| 3 | Reviewer setup: a seeded space, a peer that's always online and can chat and call, review notes | desktop client or bot |
| 4 | Device test pass: the `nm` scan, NAT64, iPad or iPhone-only, calls, background check | Mac + device |
| 5 | Upload through Xcode Cloud, fill in the test information, submit the first build to Beta App Review | App Store Connect |

## Sources
- [App Review Guidelines](https://developer.apple.com/app-store/review/guidelines/)
- [TestFlight – Provide test information](https://developer.apple.com/help/app-store-connect/test-a-beta-version/provide-test-information/)
- [TestFlight overview](https://developer.apple.com/testflight/)
- [Upcoming requirements (SDK minimums)](https://developer.apple.com/news/upcoming-requirements/)
- [Expo: App Store Connect minimum SDK 26](https://expo.dev/blog/app-store-connect-minimum-sdk-26)
- [Describing use of required reason API](https://developer.apple.com/documentation/bundleresources/describing-use-of-required-reason-api)
- [Kotlin: Apple privacy manifest](https://kotlinlang.org/docs/apple-privacy-manifest.html)
- [Forum: "Required Reason" API – stat()](https://developer.apple.com/forums/thread/734750)
- [Forum: Guideline 1.2 – User-Generated Content](https://developer.apple.com/forums/thread/807358)
- [Forum: Audio and VoIP background mode](https://developer.apple.com/forums/thread/786110)
- [Overview of export compliance](https://developer.apple.com/help/app-store-connect/manage-app-information/overview-of-export-compliance)
- [Export compliance documentation for encryption](https://developer.apple.com/help/app-store-connect/reference/export-compliance-documentation-for-encryption)
- [Forum: Export compliance for French distribution](https://developer.apple.com/forums/thread/725047)
