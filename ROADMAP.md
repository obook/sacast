# Roadmap

sacast started from sbcast: screen capture, menu and session are shared,
the receiver protocol is new.

## Receiver protocol

Done:

- [x] Find receivers with mDNS (name, id, model)
- [x] Stub sender: runs the capture and drops the frames, so the menu's stats work without a receiver
- [x] Local test receiver: UxPlay (`uxplay -n Test -p`), open access
- [x] Test receiver without FairPlay: UxPlay built from source with a local patch that takes a 16-byte `ekey` as the AES key in clear (a real `ekey` is 72 bytes). The video and the rest of the session can be written before FairPlay. The patch stays out of this repo, UxPlay being GPL-3. Checked: both `SETUP` steps answer 200 and open the video port
- [x] Read the receiver's info (`GET /info`): `sacast info`, and logged at each cast. Checked on UxPlay
- [x] When a receiver announces several addresses, pick the one on the PC's network (UxPlay also announced the Docker bridge address)
- [x] Probe of `COL-A14`, an open Android receiver that announces `AppleTV3,2` (`rmodel` says `AndroidTV3,2`, MAC all zeros): `OPTIONS` gets an HTTP/1.1 `200` with no method list, and the first FairPlay request (`POST /fp-setup`, 16 bytes) gets a valid 142-byte `FPLY` reply, with no pairing before. It speaks FairPlay
- [x] Probe of a Samsung S85F TV at home (`77" OLED`), with Apple's AirPlay SDK 3.6: flag 0x200 (one-time pairing), legacy `/pair-setup` answered 403. Its features say HomeKit pairing (bits 46, 48), CoreUtils encryption (38), PTP (41), and neither FairPlay (14) nor legacy pairing (27): its streams are keyed by pairing alone. It is the test receiver for the HomeKit path
- [x] Pairing without PIN: `/pair-setup` swaps Ed25519 keys, `/pair-verify` agrees an X25519 secret and checks both signatures. Checked on UxPlay, which verifies ours. `sacast info` tries it and prints `pairing ok` or the step that failed: at school, it shows which step a password blocks

To do, in order:

- [x] `sacast list` shows `password` or `pin` when a receiver announces it asks one (TXT `pw`, `pin`, status flags 0x80 and 0x8). Read at school on 77 receivers: the 37 Apple TV HD (`AppleTV5,3`, port 7000) all ask a password, and the PINs come from PCs (HP, TPV) running a receiver app. The password given at the start of the year is probably the Apple TVs'
- [x] `sacast tray`: icon in the notification area. The real Apple TVs come first, one submenu per building, with an apple icon; the receivers that imitate them (Android boxes, interactive panels, PCs, Macs) are in one "Other receivers" submenu. A real Apple TV is a model that starts with `AppleTV` and is not `AppleTV3,2`, the oldest one, which the imitations announce. Receivers seen are remembered for 3 weeks and pinged at each search (no cast yet)
- [ ] `sacast info` on a real Apple TV HD at school (`Apple TV D02`): model, version, status flags; check that it asks the password. Read its features too: HomeKit pairing (bits 46, 48) and CoreUtils encryption (38) mean the Samsung TV's path works there, FairPlay (14) without them means the legacy key exchange. `COL-A14` is done (open, Android)
- [x] PIN pairing (HomeKit): `sacast pair` asks the receiver for a PIN (`/pair-pin-start`), runs SRP-6a with it (3072-bit group, SHA-512), then swaps Ed25519 keys under ChaCha20-Poly1305. The keys go in `~/.config/sacast/pairings.tsv`, readable by the user only; `sacast info` then runs the HomeKit pair-verify. Checked on the Samsung TV: paired once, then verified on a new connection
- [ ] After a HomeKit pair-verify, encrypt the RTSP connection (ChaCha20-Poly1305, keys from HKDF with `Control-Salt`), then find the AirPlay 2 `SETUP` for mirroring and how its stream keys come from the pairing. Test on the Samsung TV. Next step; pyatv and the public AirPlay 2 notes are the sources, UxPlay does only the legacy session
- [ ] Access modes an Apple TV can be set to, by hand or by device management (AirPlay Security payload): first-time passcode, passcode each time, or a known password shared by all the devices (the school's case: the password is known, it stays out of the repo). Find how each one shows in `/info` or the mDNS record, and which step takes the password (hypothesis: the pairing step, in place of the PIN). Ask for it in the menu and with `--password`
- [ ] "Same Wi-Fi network only" access: check that it does not block a wired PC
- [ ] Legacy key exchange (FairPlay), for receivers without HomeKit pairing such as `COL-A14`, which answers its first step. Only if the Apple TV HD needs it too, or once the rest works. UxPlay is a receiver, so it only decrypts: it replays four canned 142-byte phase 1 answers, echoes 20 bytes of the 164-byte phase 2 message, and `playfair_decrypt` turns the 72-byte `ekey` into the AES key. A sender must build the phase 2 message and encrypt `ekey`, and no code here does that. UxPlay's `playfair` is GPL-3 and sacast is MIT: read it, do not copy it. Main risk: no public specification of the sender side
- [x] Session setup for the video: `SETUP` with `ekey` and `eiv` (a binary plist), then `SETUP` with the type 110 mirror stream and its `streamConnectionID`, then `RECORD`, then `POST /feedback` every 2 s. The type 96 audio stream comes with the sound
- [x] Video: H.264 frames over TCP, AES-128-CTR, with the packet layout in "What UxPlay shows". Checked on the patched UxPlay: it shows the PC's screen, 30 frames a second, for 40 s without a cut.
- [x] Clock sync, NTP: the cast answers the receiver's requests on the timing port, with the clock of the frames' timestamps. Checked on UxPlay: offset 0.1 ms, 1 to 2 ms from capture to display
- [ ] Clock sync, PTP: what AirPlay 2 receivers use (features bit 41), such as the Samsung TV
- [ ] Sound: AAC-ELD or ALAC over RTP
- [ ] Reconnect after a loss; report reconnections and network drops to the menu
- [ ] PIN entry in the menu (`sacast pair` asks it on the command line)
- [ ] Password, as at school: choose an Apple TV in the list, type its password once in a dialog, then never again for that Apple TV unless the password changes (ask again when it is refused). Keep one password per Apple TV id in `~/.config/sacast/`, readable by the user only; the desktop keyring (KWallet) could replace the file later
- [ ] Test on a real receiver

## What UxPlay shows

Read from UxPlay's receiver code (December 2026), as a guide for the sender. UxPlay is GPL-3 and LGPL-2.1: ideas and layouts only, no code.

Requests of a legacy mirroring session, on one connection: `GET /info`, `POST /pair-setup` (32 bytes, the sender's Ed25519 key; with a PIN, `/pair-pin-start` then `/pair-setup-pin` in three steps), `POST /pair-verify` twice (X25519 and Ed25519 keys, then a signature), `POST /fp-setup` twice, `SETUP` (`ekey`, `eiv`, timing), `SETUP` (`streams`), `RECORD`, then `POST /feedback` every 2 s (UxPlay complains after 8 s without, then drops the sender), and `TEARDOWN`.

- Video key: `SHA512("AirPlayStreamKey" + streamConnectionID + key)`, `SHA512("AirPlayStreamIV" + streamConnectionID + key)`, first 16 bytes of each, with `streamConnectionID` written in decimal. `key` is the 16-byte key from the FairPlay step; after a pair-verify, both sides replace it with the first 16 bytes of `SHA512(key + X25519 secret)`. The keystream runs on across the packets; SPS/PPS packets are not encrypted and do not move it.
- Each video packet on the mirror TCP port has a 128-byte header: payload size (4), type (1: 0 frame, 1 SPS/PPS, 2 heartbeat, 5 report), flags (1), option (2), timestamp (8), then zeros. The first frame must carry the timestamp of the SPS/PPS packet. NAL units are length-prefixed.
- Audio: `ct` 2 is ALAC (352 samples a frame), 8 is AAC-ELD (480), at 44.1 kHz, in RTP over UDP with a control port for sync and resend requests.
- The `SETUP` with `ekey` and `eiv` comes first: it creates the session state the `streams` step needs.
- Checked by casting to the patched UxPlay: the header fields are little-endian, and the key is hashed with the X25519 secret as above. To check on a real Apple TV.

## Menu

Done:

- [x] Audio delay in 50 ms steps, from -500 to 1500 ms (negative: the image waits), applied at the next cast: changed live, it froze the image in sccast
- [x] Name a missing GStreamer element and its package at start

To do:

- [ ] Tune the alert thresholds on a real receiver and the school network
- [ ] `f` freezes the image, as in sbcast and sccast (obook/sbcast#11): the receiver keeps the current frame with "Freeze" in its top right corner, `f` again goes live. Port sbcast's overlay and frame probe once video reaches a receiver

## Packaging

Done:

- [x] First release, v0.1.0 (preview: list and info, no cast yet): .deb for KDE neon and Ubuntu 26.04

To do:

- [ ] Cast for one hour without a cut

## Links

- [Apple Platform Deployment: AirPlay Security payload settings](https://support.apple.com/guide/deployment/airplay-security-payload-settings-dep09c789dce/web), the access modes a school sets on its Apple TVs
- [Apple Developer: AirPlaySecurity](https://developer.apple.com/documentation/devicemanagement/airplaysecurity) and [AirPlay payload](https://developer.apple.com/documentation/devicemanagement/airplay)
- [Unofficial protocol specification](https://git.sudo.is/mirrors/openairplay-airplay-spec/src/branch/master/index.html): `/info`, TXT record fields (`pw`), mirroring
- [pyatv](https://github.com/postlund/pyatv), Python client for Apple TV, with pairing ([protocol notes](https://pyatv.dev/documentation/protocols/))
- [UxPlay](https://github.com/FDH2/UxPlay), open source mirroring receiver for Linux: a test receiver, and a reference for pairing and the password
- [shairport-sync](https://github.com/mikebrady/shairport-sync), open source audio receiver, AirPlay 2 pairing
- [openairplay2](https://github.com/st3fan/openairplay2), open source receiver; its release notes say AirPlay 2 replaces the old password with pairing
