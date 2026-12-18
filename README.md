# Shroud

**Metadata out. Pixels intact.**

![Shroud dashboard](docs/screenshot.png)

Shroud is a local, offline-first metadata sanitizer for photos and videos. It edits container-level metadata without recompressing media, verifies that decoded pixels/streams are unchanged, writes atomically, and never phones home.

Status: **v0.1 — core + CLI + Linux desktop app working**, Android deferred. Cross-platform Rust core aimed at Linux, Windows, and Android.

## What it strips

| Format | Removed | Kept intact |
| --- | --- | --- |
| JPEG | EXIF (except minimal orientation tag when needed), XMP, COM, APP3–APP13/APP15, non-JFIF APP0, non-Adobe APP14, non-ICC APP2 | SOF/SOS/scan data byte-identical, JFIF, ICC profile, Adobe colour transform |
| PNG | `eXIf`, `tEXt`, `zTXt`, `iTXt`, `tIME` | `iCCP`, `gAMA`, `cHRM`, `sRGB`, `IDAT`, palette/transparency |
| WebP | `EXIF`, `XMP ` (and clears EXIF/XMP flags in `VP8X`) | `VP8/VP8L`, `VP8X`, `ICCP`, `ALPH`, `ANIM` |
| HEIC/HEIF | Exif/XMP metadata item declarations and references (`meta/iinf`, `iloc`, `iref`, `iprp/ipma`) | `mdat` payload untouched; structural verification only (no proprietary pixel decode) |
| MP4/MOV | `udta`, `meta`, XMP `uuid` boxes | `mdat` payload/sample tables kept byte-identical; `stco`/`co64` chunk offsets adjusted if `mdat` shifted |
| MKV/WebM | `Tags`, `Attachments`, `Chapters`, `Info` title/muxing/writing/date fields; stale `SeekHead`/`Cues` if offsets shifted | Clusters and stream data kept intact |

## Safety contract

1. **No recompression** — metadata surgery happens at container level only.
2. **Atomic output** — bytes are written to a hidden temp file in the same directory, verified, then renamed over the target. Original stays untouched on any failure.
3. **Verification before commit**:
   - file SHA-256 before/after
   - decoded RGBA pixel SHA-256 must match 100% for JPEG/PNG/WebP
   - dimensions match
   - ICC profile hash matches
   - orientation check (minimal orientation block preserved for JPEG; removal elsewhere is reported as a warning)
   - video: structural validation + `ffprobe` stream signatures and packet payload SHA-256 sequence when the `ffmpeg` feature is enabled and `ffprobe` is available
   - HEIC: structural verification only, explicitly reported
4. **Backups** — optional `--backup` stores originals by SHA-256 in a sidecar store plus SQLite metadata; `restore` verifies the hash before overwriting.
5. **Logs** — SQLite history + append-only `history.jsonl`.
6. **No network, no telemetry.** Update checks are explicitly opt-in (updater work in progress).

## CLI

```sh
shroud scan ~/Pictures --json
shroud inspect photo.jpg
shroud sanitize photo.jpg --backup
shroud sanitize ~/Pictures --dry-run --exclude '*.thumb.jpg' --json
shroud batch ~/DCIM --state batch.json --json
shroud verify photo.jpg --json
shroud restore <sha256> --to photo-restored.jpg
shroud watch ~/Pictures ~/Downloads --backup --interval 30
```

Exit codes: `0` ok, `1` partial (some files failed), `2` failure, `3` usage error.

### Start / Files / Results (plain-language desktop flow)

The desktop app is intentionally worded for non-technical use:
- **Start** shows three steps: Find files → Clean them in Files → or turn on Auto Protect. Paste a file/folder path and press **Find files**.
- **Files** lists what was found; press **Clean these files** (or tick **Test only** to preview with no changes).
- **Hidden Info** reads one file without modifying it and shows **Before cleaning** vs **After cleaning** metadata, plus a safety check.
- **Results** lists cleaned files with friendly PASSED/FAILED checks (photo looks identical, same width & height, colours/profile kept, rotation kept, streams/data unchanged for videos).

### Auto Protect

Auto Protect is **manual/opt-in** — it never starts by itself. In the desktop app, open **Start → Auto Protect**, enter folder path(s) and an interval, then click **Turn on Auto Protect**. Existing files are skipped when it starts; only newly added or changed media is sanitized automatically (with the selected backup/date settings), and results stream into the Start report and Results. Click the button again to turn it off.

### Hidden Info (before / after)

The **Hidden Info** tab shows:
- metadata currently embedded (“Before cleaning”, with each strippable item marked **WILL BE REMOVED**),
- what remains after sanitizing (“After cleaning”, with kept items such as JFIF/ICC/Adobe),
- a read-only safety-check preview (pixel hash, dimensions, ICC/orientation, or video preview note).

![Hidden Info — before and after cleaning](docs/photo-info.png)

The Settings tab also has a mirrored **Auto Protect on/off** switch with a clear ON/OFF badge, synced with the Start toggle.

On Windows the same behavior is available through the CLI watcher (`shroud.exe watch ...`), started manually or via the provided opt-in startup script; nothing installs or runs automatically unless you run that script.

Data directory defaults to `$SHROUD_DATA_DIR`, then `$XDG_DATA_HOME/shroud`, then `~/.local/share/shroud`. It holds `shroud.db`, `backups/`, `history.jsonl`, and the default batch state file.

`--remove-gps`, `--remove-device`, and `--randomize-dates` are accepted compatibility flags:
- sanitize strips all embedded container metadata by default (including GPS/device/timestamps).
- `--randomize-dates` randomizes the output file times and records provenance `fabricated` in the operation log. Without it, filesystem timestamps are left as the OS provides after atomic rename.
- `--dry-run` performs metadata removal + verification in memory/temp without touching the original.

### Platform notes

- **Linux:** core + CLI + Tauri 2 desktop app tested and built as `.deb` and `.AppImage`.
- **Windows:** Rust core/CLI are cross-platform; SQLite is bundled so no system dependency. The Windows UX is a CLI watcher that auto-starts and sanitizes configured folders. Build with `cargo build --release -p shroud-cli --no-default-features` if `ffprobe` is not installed, then run e.g. `shroud.exe watch "C:\Users\you\Pictures" "C:\Users\you\Downloads" --backup --interval 30`. For auto-start, run `installers/windows/install-startup.ps1` (registers a per-user `ShroudWatcher` logon task; remove with `Unregister-ScheduledTask -TaskName ShroudWatcher`). `--once` is available for scheduled tasks instead of a resident watcher.
- **Android:** deferred until desktop + CLI are green; Kotlin app + UniFFI bindings over the same Rust crates. `rusqlite` is bundled for portable builds; `ffmpeg` probing stays behind a feature flag.

## Build & test

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p shroud-cli
```

Requires Rust 1.85+ (tested with 1.100.1 / edition 2024). Keep build output outside the repo:

```sh
export CARGO_TARGET_DIR="$HOME/.cache/shroud-target"
```

`ffprobe` is only used by the CLI's default `ffmpeg` feature for video stream/packet verification; build with `--no-default-features` or omit `--features ffmpeg` where it is unavailable (video verification falls back to structural checks and reports that warning). Image decoding uses the pure-Rust `image` crate; no AI/OCR/models and no FFmpeg linking.

## Workspace layout

```text
shroud/
├── crates/
│   ├── shroud-common/      # errors, format detection, shared types, wildcard match
│   ├── shroud-image/       # JPEG/PNG/WebP/HEIC byte-level metadata surgery
│   ├── shroud-video/       # MP4/MOV BMFF + MKV/WebM EBML metadata surgery
│   ├── shroud-metadata/    # format dispatch for inspect/strip/structural check
│   ├── shroud-integrity/   # SHA-256, pixel hashes, ICC/orientation, ffprobe probes, verification
│   ├── shroud-scanner/     # recursive scan, ignore rules, exclude globs
│   ├── shroud-store/       # SQLite WAL history/backups + append-only JSONL
│   └── shroud-core/        # atomic plan → temp → verify → commit/rollback pipeline
├── cli/                    # `shroud` binary
└── frontend/               # vanilla HTML/CSS/JS UI for Tauri desktop
```

## License

Apache-2.0. See [LICENSE](LICENSE).
