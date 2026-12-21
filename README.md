# episodic

**Produce and publish video and podcast episodes from local files.** A local-first command-line toolkit for planning, producing, and publishing episodes to YouTube.

[![CI](https://github.com/pacharanero/episodic/actions/workflows/ci.yml/badge.svg)](https://github.com/pacharanero/episodic/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/episodic-cli.svg)](https://crates.io/crates/episodic-cli)
[![Licence: AGPL-3.0-or-later](https://img.shields.io/badge/licence-AGPL--3.0--or--later-blue.svg)](LICENSE)

The installed command is `eps`. It orchestrates the local tools you already use, preserves your episode records as ordinary files, and only records remote state that YouTube confirms.

## Quick start

Install the CLI with Cargo:

```bash
cargo install episodic-cli
```

Create a channel workspace and its smallest valid configuration:

```bash
mkdir my-channel && cd my-channel
cat > eps.toml <<'EOF'
schema_version = 1

[channel]
id = "my-channel"
name = "My Channel"
timezone = "Europe/London"
EOF
```

Check the workspace, then create the first episode:

```bash
eps doctor
eps channel validate
eps episode new 2026-09-15 'First episode'
```

`eps doctor` reports which optional production tools are available without running them or reading credentials. See the [getting-started guide](docs/getting-started.md) for release-binary installation, shell completions, and the full configuration example.

## See it work

```bash
eps episode new 2026-09-15 'EHRs and cognitive load' --guest 'Dr Example'
```

Example output:

```text
Created episodes/in-planning/2026.09.15-ehrs-and-cognitive-load
  2026.09.15-ehrs-and-cognitive-load.md (160 bytes)
  2026.09.15-ehrs-and-cognitive-load.episode-data.md (2270 bytes)
```

```bash
eps audio process 2026.09.15-ehrs-and-cognitive-load.mp4
```

Example output:

```text
Wrote ./2026.09.15-ehrs-and-cognitive-load.processed.mp4
  measured -19.0 LUFS, normalised to -16.0 LUFS
```

```bash
eps transcript extract 2026.09.15-ehrs-and-cognitive-load.processed.mp4
```

Example output:

```text
Wrote ./2026.09.15-ehrs-and-cognitive-load.wav
```

```bash
eps transcript transcribe 2026.09.15-ehrs-and-cognitive-load.wav
```

Example output:

```text
Transcribing with turbo on cpu; this takes a while.
Transcript: removed 10 of 233 cues: 10 repeated cue(s) from 20:55 over silence (-91.0 dBFS peak)
Wrote ./2026.09.15-ehrs-and-cognitive-load.srt, ./2026.09.15-ehrs-and-cognitive-load.vtt, ...
```

```bash
eps episode validate .
```

Example output:

```text
Episode: EHRs and cognitive load
Stage: in-planning
Ready for upload: no
Artefacts:
- captions: present (./2026.09.15-ehrs-and-cognitive-load.srt)
- chapters: missing (./2026.09.15-ehrs-and-cognitive-load.chapters.txt)
- tags: missing (./2026.09.15-ehrs-and-cognitive-load.tags.txt)
  ... and the rest of the artefact list
Findings: none
Next action: Record the episode
```

Then `eps metadata chapters|tags|description`, `eps thumbnail frames|compose`, and `eps youtube upload --apply`, which records only what YouTube confirms:

```bash
eps youtube upload 2026.09.15-ehrs-and-cognitive-load --apply
```

Example output:

```text
Video ID: dQw4w9WgXcQ
  confirmed: upload
  confirmed: captions (1 track(s))
  confirmed: thumbnail (unverified)
  confirmed: privacy unlisted
  recorded: Video ID
  recorded: YouTube URL
  recorded: Upload Date
  recorded: Captions
```

## Installation

```bash
cargo install episodic-cli             # from crates.io; installs `eps`
cargo binstall episodic-cli            # prebuilt binary, requires cargo-binstall
```

Or without a Rust toolchain, on macOS and Linux:

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/pacharanero/episodic/releases/latest/download/episodic-cli-installer.sh | sh
```

On Windows, PowerShell:

```powershell
irm https://github.com/pacharanero/episodic/releases/latest/download/episodic-cli-installer.ps1 | iex
```

An `.msi` is attached to each release, and prebuilt binaries are published for macOS (Apple silicon and Intel), Linux (x86-64 and ARM64), and Windows (x86-64).

`eps` orchestrates tools you already have rather than reimplementing them, so install what you intend to use: **FFmpeg** for audio and frames, **Whisper** for transcription, **ImageMagick** for thumbnails, and a **language-model CLI** for generated metadata. Run `eps doctor` to see what is present and what is missing.

Install shell completions with `eps completions install`. It detects the current shell, or use `eps completions install --shell zsh`. It writes only the completion file and prints any setup still needed; it never edits shell startup files. Use `eps completions bash|zsh|fish|powershell|elvish` to print a script for a custom setup or package manager.

## What it is

A **local-first** production and YouTube-publication toolkit. The filesystem is the source of truth: episode state, channel policy, generated metadata, and publication records are all ordinary files in your own directories. There is no database, no hosted control plane, and no account to create. Delete `eps` and your episodes are still there, still readable, still yours.

Adding a channel is a TOML file, not a code change. Editorial policy - chapter counts, tag limits, description headings, loudness targets, thumbnail fonts, playlist IDs - is configuration, so a second channel needs no new code.

**What it is not:** a video editor, recording platform, transcription engine, replacement for FFmpeg, Whisper, or ImageMagick, or an autonomous publishing agent. It is not a SaaS workspace, editorial calendar, team-collaboration system, social scheduler, analytics or metrics dashboard, SEO tool, or A/B-testing service. It can generate local social drafts, but never posts or schedules them. YouTube is its only remote publication destination. It drives the tools that do the work, and it is careful about what it records as true.

## The episode lifecycle

### Planning

`eps episode new` creates the episode folder, show notes, and a metadata skeleton built entirely from channel configuration - playlists, archive destinations, recording links, YouTube defaults, host. `eps episode list` groups everything by lifecycle stage, understands the `YYYY.MM.DD-slug` convention, and descends into year subdirectories for a back catalogue. `eps episode promote` moves an episode between stages, and refuses to publish an episode with no recorded video ID, or to move backwards, without `--force`. `eps episode rename` gives an episode a new title, date or both: the folder and every file named for it take the new name, and the record, show notes and thumbnail follow. It warns about editor projects whose links the rename breaks, or that it could not check, and changes nothing on YouTube.

### Pre-production and audio

`eps audio analyse` measures loudness and changes nothing. `eps audio process` applies the channel's two-pass loudness chain - high-pass, denoise, dynamic normalisation, then linear `loudnorm` using measurements from the first pass - and copies the video stream rather than re-encoding it, so mastering never costs a generation of picture quality.

### Post-production

| Step | Command |
|---|---|
| Transcribe | `eps transcript extract`, then `eps transcript transcribe` for the srt/vtt/txt/json/tsv family |
| Chapters | `eps metadata chapters` |
| Tags | `eps metadata tags` |
| Description | `eps metadata description` |
| Thumbnail quotes | `eps metadata quote` |
| Social drafts | `eps metadata social <task>` |
| Archive post | `eps metadata archive` |
| Frames | `eps thumbnail frames` |
| Thumbnail | `eps thumbnail compose` |

Generation, validation, and retry are one operation. Nothing is written until an attempt satisfies its task contract, and a run that cannot produce a valid answer in three attempts fails loudly rather than writing the last bad one. Rejected attempts are reported even when a later one succeeds, so a model that is drifting is visible. An existing artefact is never regenerated without `--force`, which protects your edits.

With `--into-record`, a social draft goes straight into its platform's `Draft` block in the episode record, and a draft already there is kept unless you pass `--force`. A channel can have `eps` add the episode's watch link itself, after the post or as a first comment, so the model never types it. The forum archive post is built from the record and the formatted description in a fixed layout, with no model involved. Once you have posted by hand, `eps episode mark-posted` records the post's address and time in the record.

Transcripts are clamped to the media before they are published, because Whisper hallucinates over trailing silence: cues starting after the end of the file are dropped, and a trailing run of repeated short phrases is dropped once the audio under it measures silent. Chapter coverage is checked against the end of the transcript, which is what catches a model that only saw part of the episode.

### Publication

`eps youtube plan-upload` shows what an upload would do and contacts nothing. `eps youtube upload --apply` does it, through the YouTube Data API via `google-youtube3` - no browser, no third-party CLI. `verify` compares the record against the destination, and `captions`, `thumbnail` and `playlist` repair an already-uploaded episode one piece at a time.

Uploads use the resumable endpoint, so an interrupted large upload resumes rather than restarting. **Uploads default to unlisted**; making a video public is a separate command.

### Retention

`eps storage audit` reports known media-retention candidates older than the channel's configured retention period, using the date in the episode directory rather than filesystem timestamps. `eps cleanup plan <episode>` identifies reproducible clutter and reports ambiguous source media; `eps cleanup apply <episode> --apply` moves only the selected artefacts into an episode-local quarantine. It never permanently deletes media, and the exact uploaded master is protected from the publication record.

## Safety

The things that stop a tool like this from ruining an afternoon:

- **Read-only commands never write.** Local writes honour `--dry-run`, and the plan it prints is what an apply performs. Remote and destructive actions additionally require `--apply`.
- **Nothing is recorded that was not confirmed.** The video ID is written the instant the upload returns, because everything after that can be retried and an unrecorded ID cannot be recovered. Captions are recorded only where YouTube reports tracks, a playlist only where YouTube reports the video in it, and the thumbnail - which the API cannot read back - is labelled unverified.
- **Eventual consistency is expected, not mistaken for failure.** Confirmation is polled for about a minute. Work that has not appeared by then is reported as unconfirmed, records nothing, and exits zero.
- **Edits change only what they are asked to change.** No template rebuild, no reordering, no reflowing, no normalising of whitespace or line endings. A field holding a real value is never replaced without `--force`, a repeated update is a no-op rather than a rewrite, and every document shape in the real archive round-trips byte-for-byte.
- **A failed tool publishes nothing.** Outputs are staged beside their destination, probed, and only then renamed. A tool that exits successfully having written something unreadable leaves nothing behind that a later step would treat as finished work.
- **Standard data goes to stdout**, progress and diagnostics to stderr, so piping is safe.

## Configuration

[`channels/example.toml`](channels/example.toml) is a complete, fictional, commented example exercising every section `eps` understands. Only `[channel]` is required; copy the sections you actually need. See [`channels/README.md`](channels/README.md) for the schema and how asset paths resolve.

Configuration is selected by explicit `--config <path>` first, otherwise `eps.toml` in the current directory, and nothing else - no ancestor search, no environment variable, no global fallback. This is deliberately narrower than most tools: with several channels on one machine, the failure mode worth preventing is silently operating on the wrong one.

Generated metadata may use `provider = "cli"`, or Anthropic's native Messages API with `provider = "anthropic"` and `api_key_env = "ANTHROPIC_API_KEY"`. The latter names an environment variable containing the key. `eps` resolves it only while generating metadata and `eps doctor` never reads it.

## Documentation

The [browser workbench preview](docs/gui.md), started with `eps gui` in a channel folder, shows the lifecycle board, episode inspection and model routing locally, and can create and rename an episode, process its audio, draft posts into the episode record and record posts published by hand, each after showing the dry run. Moving episodes, generating chapters, tags and descriptions, and publishing from the browser are still roadmap work.

- [Getting started](docs/getting-started.md) covers installation, workspace setup, and the first episode.
- [First episode](docs/first-episode.md) walks through the local production workflow and guarded upload.
- [YouTube setup](docs/youtube-setup.md) explains the existing authorised-user credential requirement and safe upload flow.
- [Troubleshooting](docs/troubleshooting.md) explains how to use `eps doctor` and where to look when a workflow cannot proceed.
- [Channel configuration reference](channels/README.md) and the complete [example configuration](channels/example.toml) document every supported setting.

Every command takes `--format json` for scripting, and `--dry-run` to see exactly what would happen without doing it. `eps mcp` exposes the same commands to an MCP client over standard input/output; start it from a channel workspace or pass `--config /path/to/eps.toml` before `mcp`. MCP mutations require an explicit `apply: true` input field, including local writes, and remote or destructive commands retain their normal apply safeguards.

## Diagnostics

`eps doctor` reports what is configured and what is installed: the selected config and workspace root, episode directory, FFmpeg and ffprobe, ImageMagick, Whisper, configured model CLIs, prompt templates, thumbnail font, and YouTube credential presence and permissions. Errors exit non-zero; absent optional setup is a warning.

It is deliberately conservative. It never executes a tool, reads a credential, refreshes a token, or contacts a service, so it does not check versions and cannot confirm that a model is available or a credential still valid. It tells you what it did not check.

## Status

Early, but real. One full episode has been produced and uploaded with it end to end. The command surface above exists and is tested; `eps commands`, `<command> --schema`, and `<command> --template` expose machine-readable contracts for future local GUI and MCP surfaces. What remains is listed in [`spec/roadmap.md`](spec/roadmap.md), and faults found in real use are tracked with reproduction steps in [`spec/defects.md`](spec/defects.md).

Known gaps worth knowing before you adopt: OpenAI and Ollama Cloud currently route through a configured CLI (`provider = "cli"`), while Anthropic has native support. Release readiness still needs a second real channel, MCP safety scenarios, and clean-machine installation evidence.

## Development

```bash
s/test     # the whole test suite
s/lint     # formatting check and strict Clippy
s/build    # release binary
```

The design specification lives in [`spec/`](spec/README.md): [architecture](spec/architecture.md), [filesystem state](spec/filesystem-state.md), [episode lifecycle](spec/episode-lifecycle.md), the [artefact contract](spec/artefact-contract.md), and the [resolved decisions](spec/decisions.md) with the reasoning behind them. Read [`agent-instructions.md`](agent-instructions.md) before making changes.

Contributions are welcome. Report a security vulnerability privately as described in [`SECURITY.md`](SECURITY.md), not in a public issue.

Releases are one command, `s/version++ [patch|minor|major]`: it bumps the version, regenerates [`CHANGELOG.md`](CHANGELOG.md), and lands the result on `main`, after which CI tags it and builds and publishes the release.

## Licensing

Code is licensed under the [GNU Affero General Public License v3.0 or later](LICENSE); documentation and specification content under CC-BY-SA-4.0. Copyright Dr Marcus Baw and Koloki Ltd.

This project is deliberately not available for proprietary subsumption. Commercial proprietary use requires a separate licence.
