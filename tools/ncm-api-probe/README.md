# ncm-api-probe

Read-only probe for `ncm-api-rs`, an unofficial Rust implementation of the
NetEase Cloud Music web API. It exists to decide whether an open-source backend
is viable before adding one to `ncm-tui`.

The probe does **not**:

- ask for an API key or account credentials
- log in or scan a QR code
- persist cookies or tokens
- print cookie values, QR keys, or playback URLs

It only answers: can this SDK register an anonymous device, search, read
lyrics, obtain a playback URL, read daily recommendations, and start the QR
login flow?

## Run

```sh
cd tools/ncm-api-probe
cargo run --release
cargo run --release -- --query "晴天 周杰伦"
cargo run --release -- --json
cargo run --release -- --skip-qr
```

The `--json` mode is intended for collecting a repeatable snapshot; the default
text mode is easier to read.

## Observed result

On 2026-11-26, from the current Linux host:

```text
anonymous    200   anonymous token registered
search       200   5 songs
lyric        200   2623 bytes
stream v1    error Invalid parameter: Unknown error
stream       200   MP3 320 kbps, URL present (legacy endpoint)
daily        200   30 songs
QR key       200   key present
QR create    200   login URL present
QR poll      200   code 801 (waiting for scan)
```

Exit status is 0 when the read paths and the legacy stream URL work; the
`stream_v1` failure is recorded separately because the legacy endpoint is a
working fallback.

## What this means

- The SDK can perform read-only catalogue access without the official Open
  Platform API key.
- `song_url_v1` is not usable in this setup. A future backend must call the
  legacy `song_url` endpoint, or implement a fallback chain.
- The QR flow returns the expected waiting state. A real login was not attempted.
- Daily recommendations work anonymously, but they are not guaranteed to be
  the signed-in user's personal recommendations; that requires login.
- No cookie or token is written to disk, so repeat runs are independent.

## Important limits

This is an experiment, not a supported backend. The upstream SDK is version
`0.1.0`; pin it until its API is stable. Do not add it to the main binary until
playback/queue ownership and cookie storage have been designed.

The upstream project is unofficial. It may break when NetEase changes its API,
and use is subject to NetEase's terms and local copyright rules. Do not use
unblock/circumvention features.
