# Browser workbench preview

The development preview shows every episode on a lifecycle board, lets you inspect each one, and runs the first local steps: creating an episode and processing its audio. It cannot move episodes, transcribe, generate metadata or publish anything yet; those still run from the command line.

- **Board**: one column per stage. Each card shows the thumbnail (once `<base>.thumbnail.png` exists), a strip of milestone marks, the next action, and YouTube and YouTube Studio buttons once a video ID is recorded. The header has the same two buttons for the channel when `[youtube] channel_id` is set.
- **New episode**: the button beside the search field asks for the episode date, title and an optional guest, as `eps episode new` does.
- **Episode**: milestones with their detail, the upload master, the thumbnail and frame candidates (select one to enlarge), artefacts with text previews, the transcript, inspection findings, and a links panel with YouTube (including a copy button for the watch link), recording and channel-destination links.
- **Upload master**: until `<base>.processed.mp4` exists, the episode lists the media files in its folder with their size and modification time, the edited master `<base>.mp4` chosen first. **Process audio** runs `eps audio process` on the one you choose and always writes `<base>.processed.mp4`, whatever the source is called. Once the upload master exists, processing again means moving it out of the folder first; the workbench does not delete it.
- **Transcript**: once `<base>.srt` exists, **Show transcript** reads it as passages of about 30 seconds. Each timestamp opens the video at that moment once a video ID is recorded. You can search the passages and copy the whole transcript.
- **Publicity**: each platform section in the episode record, plus each `[archive.<name>]` topic, with its draft (or the title and watch link when there is no draft), a character count against `[metadata.social.<platform>-draft] max_characters`, and a copy button.
  - Bluesky, X and Threads get a compose button that opens the platform's own composer with the text filled in.
  - LinkedIn has no documented way to fill in a post, and Discourse can't pre-fill a reply. They get **Copy and open** instead: it copies the text, then opens LinkedIn's post box or the archive topic for you to paste.
  - Nothing is posted from the workbench.
- **Milestones** are derived from the files on every read. Filled squares are present, hollow are not started, a half-filled square is possibly stale (older than its input), a red circle is failing, and a dashed square is not applicable (for example media removed after publication). Hover a mark for its label, or open the episode for the full list. The same list appears in `eps episode inspect`.

The page checks every five seconds whether any episode file changed and reloads when one has, so work done in the terminal appears without pressing Refresh.

## Local steps

Every step that writes files works the same way:

1. **Preview** runs the command with `--dry-run` and shows what it would do: the folder and files `episode new` would create, or the file `audio process` would write and its FFmpeg commands. The exact `eps` command line is under **Command line**, so you can copy it into a terminal.
2. The button that runs it names the action (**Create episode**, **Process audio**) and shows the command's safety class from the registry, **Local write** for both. Changing an input discards the preview, so what runs is what you previewed. Pressing Enter previews; it never runs.
3. The step then runs as a job: a child `eps` process with the same configuration. Its state, latest progress line and elapsed time show where you started it, and **Cancel** stops it together with any FFmpeg it started. A cancelled step leaves no finished file; FFmpeg's hidden `.staging` file may remain until the next run replaces it.

One job runs at a time per episode; a second waits and says which job it is waiting for. **Jobs** in the header lists every job with its state, result, progress log and command line. The list is kept in memory and lasts until the server stops. Stopping the server with Ctrl+C cancels any job still running.

## Running it

From the source checkout, install the frontend dependencies once:

```bash
npm --prefix gui ci --ignore-scripts
```

Then run against an explicitly selected channel:

```bash
s/gui-dev --config /path/to/channel/eps.toml
```

Open the private URL printed by the server in your browser. The fragment contains a per-launch access token; do not share that URL. It is removed from the address bar and held in the tab's session storage. The server listens only on `127.0.0.1` and rejects mismatched Host and Origin headers. There is no general command endpoint: the page can ask only for the named steps above, and the server builds each command line itself, from an episode and media file it finds in the workspace. Other same-user processes with access to your terminal or browser are outside this protection boundary.

`--port 8765` selects a fixed loopback port. Without it the OS selects a free port. No browser opens automatically, no remote services are contacted by the page (YouTube and compose links open only when you select them), and credentials are not read or returned. Local upload readiness is the existing CLI inspection result, not proof of remote publication or an independent media check.

Frontend assets are currently supplied through `--assets`, not embedded in release binaries. `s/gui-dev` builds them before running the source binary; a published `eps` version predating this work will not have the command. Packaging remains part of R33.

Run `s/lint`, `s/test`, `npm --prefix gui run build` and `npm --prefix gui audit` before committing. Browser smoke checks are documented in `gui/e2e/README.md`.
