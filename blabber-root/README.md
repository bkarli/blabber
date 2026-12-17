# blabber-root

Headless, GUI-free build of the Blabber node, meant to run permanently on a
server as a **blind relay**: it propagates ciphertext for the spaces it joins but
never holds a decryption key and cannot read or write real content.

## Setup

1. Build:
   ```bash
   cargo build -p blabber-root --release
   ```
2. Install the binary and create the service user:
   ```bash
   sudo install -m 0755 target/release/blabber-root /usr/local/bin/blabber-root
   sudo useradd --system --home-dir /var/lib/blabber-root --shell /usr/sbin/nologin blabber-root
   ```
3. Run the setup wizard:
   ```bash
   sudo blabber-root setup
   ```
   Answer its prompts for display name, data directory, password, and
   (optionally) a relay invite ticket - get one from the desktop app's "Get
   relay invite" action on the space you want this relay to join. This
   writes `/etc/blabber-root/config.toml` and the password file.
4. Install and start the systemd unit:
   ```bash
   sudo install -m 0644 blabber/blabber-root/blabber-root.service /etc/systemd/system/
   sudo systemctl daemon-reload
   sudo systemctl enable --now blabber-root
   ```
5. Confirm it's running:
   ```bash
   journalctl -u blabber-root -f
   ```

## Operating

- Add a space without restarting: append an invite ticket to `invites` in
  `config.toml`, then `sudo systemctl reload blabber-root`.
- Limit how many spaces the node relays: set `max_spaces = N` in
  `config.toml` and restart. Attaching beyond the limit is refused (logged
  for config invites).
- Detaching a space (through the `SpaceManager` API in `src/space_manager.rs`)
  stops relaying it, removes the relay from the members' list and deletes it
  from `data_dir`. If its ticket is still in `invites`, it comes back on the
  next reload or restart, so remove the ticket too.
- Restart (required after changing `display_name`, `password_file` or `max_spaces`):
  `sudo systemctl restart blabber-root`.
- Stop: `sudo systemctl stop blabber-root`.
- Re-run `sudo blabber-root setup` any time to change settings; it detects
  an existing `identity.bin` and won't let you silently break it with a
  mismatched password.

## Reference

`config.toml` fields (`--config <path>` to use a non-default location):
`display_name`, `data_dir`, `password_file`, `invites`, `max_spaces` (optional) - see the comments
`blabber-root setup` writes into the file itself.

Manual password provisioning, if not using `blabber-root setup`:
- **systemd credential:**
  ```bash
  sudo install -o root -g root -m 0600 /path/to/password /etc/blabber-root/password.source
  ```
  Set `password_file` to `/run/credentials/blabber-root.service/password`
  (the unit's `LoadCredential=` line exposes it there. This exact path must
  be hardcoded in the config).
- **plain file:**
  ```bash
  sudo mkdir -p /etc/blabber-root
  echo -n "your-password" | sudo tee /etc/blabber-root/password > /dev/null
  sudo chown blabber-root:blabber-root /etc/blabber-root/password
  sudo chmod 600 /etc/blabber-root/password
  ```
  Set `password_file` to `/etc/blabber-root/password`.

Data layout under `data_dir`:
```
identity.bin                              encrypted identity
blobs/<display_name>/                     Iroh blob storage
spaces/<display_name>/<space-uuid>/       synchronized space and room data
```

## Push notifications (optional)

The default build relays only. Building with the `push` feature lets the
node send iOS (APNs) and Android (Firebase Cloud Messaging) push
notifications when new (still encrypted) messages arrive
in a space it relays:

```bash
cargo build -p blabber-root --release --features push
```

and add to `config.toml`:

```toml
[push.apns]
key_path = "/etc/blabber-root/AuthKey_XXXXXXXXXX.p8"   # your Apple token-auth key
key_id = "XXXXXXXXXX"
team_id = "YYYYYYYYYY"
topic = "com.example.blabber"                          # the app's bundle id
sandbox = false                                        # true for development builds

[push.fcm]
service_account = "/etc/blabber-root/firebase-service-account.json"
```

Either section can be left out; phones on that platform then get no pushes.

How it works:
- Phones register a device token per space over the iroh protocol
  `blabber/push/1`, proving membership with a key that only members can derive
  from the space key. The relay still can't decrypt anything.
- A push carries only the space and room ids (`mutable-content`); the app
  fetches and decrypts the message itself. The sender's own devices aren't
  notified, and each device gets at most one push per room per 30 seconds.
- Tokens live in `data_dir/push/tokens.bin` (mode 0600). Tokens APNs reports
  as unregistered are removed.
- Relay tickets made before push existed still work, but those spaces get no
  pushes. To enable push for one, detach the space, then attach a fresh relay
  ticket from a member (attaching a new ticket for a space that is already
  attached keeps the old one).
- The source is open: anyone can build this, but only the holder of the Apple
  key for the app's bundle id can deliver notifications to that app.
- A build without `push` ignores `[push]` with a warning.
- The iOS app (`topic = "com.tiberobo.blabber"`) registers once the user turns
  on Settings → Notifications, with every relay in the member list of each of
  its spaces, and unregisters on leaving a space or logging out. APNs keeps
  separate environments: TestFlight and App Store builds need `sandbox = false`,
  builds run from Xcode need `sandbox = true`. A token from the other
  environment is rejected as `BadDeviceToken`, and the relay then drops it.
- The Android app registers its FCM token the same way. FCM needs a Firebase
  project with an Android app for `com.tiberobo.blabber`: put its
  `google-services.json` in `blabber-android/app/`, and give the relay a
  service-account key (Firebase console → Project settings → Service accounts
  → Generate new private key). The relay sends a data message with the space
  and room ids at high priority, and the app shows the notification itself.
  Tokens FCM reports as `UNREGISTERED` are removed.
