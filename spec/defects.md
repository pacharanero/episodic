# Defects

Faults found in real use, with reproduction steps and the evidence that produced them. Item codes are stable and must not be renumbered or reused.

Legend: `[x]` fixed, `[~]` partially fixed, `[ ]` open

Roadmap milestones live in [roadmap.md](roadmap.md); resolved design decisions live in [decisions.md](decisions.md). This file records defects in implemented behaviour, which are neither.

## Source of these findings

F1 to F5 were all found in a single session on 2026-09-25, processing one real Everything Digital Health episode end-to-end with `eps 0.1.0`: a 21:45 1080p30 edited master through `audio analyse`, `audio process`, `transcript extract`, `transcript transcribe`, `metadata chapters|tags|quote|description`, `thumbnail frames|compose`, `episode new|promote|set|set-tags|mark-playlist|validate`, and `youtube plan-upload|upload|verify|playlist`, ending in a successful unlisted upload with captions, thumbnail, and two playlists.

This is the first end-to-end production run and therefore the beginning of R18 acceptance evidence. None of the defects below are architectural; each is a small, local fix.

All of F1 to F5 are now fixed, with tests, but that is test evidence rather than a second production run: the fixes have not yet been exercised against a real episode and the live API together. R18 still wants that run. F6 was found separately, while verifying the README's instructions.

What worked without incident, and is worth not regressing: `--dry-run` plans matched what applying did; the chapter task rejected its own first attempt for violating the contract and regenerated; `audio analyse` correctly attributed a post-processing true-peak overshoot to encoder behaviour and advised against reprocessing; `episode set` refused to overwrite non-placeholder values without `--force`; `doctor` was explicit about the limits of its own checks.

---

## F1 - Remote verification does not tolerate eventual consistency

- [x] **Fixed.** Confirmation is polled over about a minute, and unconfirmed is now a third outcome distinct from failure.

`youtube upload` and `youtube playlist` write successfully, then immediately read back to confirm. The YouTube Data API is eventually consistent, so the read can return stale state and the command reports failure for work that in fact succeeded.

Observed twice in one run:

```
FAILED: captions uploaded but YouTube reports none
Error: some steps could not be confirmed; the video ID is recorded, so they can be retried
```

```
FAILED: playlist <ID> was added but YouTube does not report the video in it
Error: the repair could not be confirmed
```

Both had succeeded. `youtube verify` about 30 seconds later reported `Captions: 1 track(s)`; a further check about 45 seconds after the playlist call reported the video in both playlists. No retry was issued and nothing was re-uploaded.

**The verification itself is correct and must stay.** R10 deliberately records nothing the destination has not confirmed, and that invariant did its job: the video ID was written before anything else was attempted, so the 417 MB upload was never at risk and the remaining steps were retryable. The defect is only that confirmation is attempted once, immediately, with no allowance for propagation.

Consequences today:

- A fully successful upload exits non-zero, so any script or scheduled agent treating exit status as truth will conclude the upload failed.
- Confirmed steps are recorded and unconfirmed ones are not, so the episode record ends up incomplete after a run that actually completed. See F5 for how that compounds.
- Repeated false negatives train the operator to disbelieve real ones.

Suggested fix: bounded retry with backoff before declaring failure - poll confirmation a few times over roughly 30-60 seconds. Distinguish three outcomes rather than two: confirmed, not yet confirmed within the window (exit zero, record nothing, say plainly that it is unconfirmed and how to re-check), and positively contradicted by the destination (a real failure). Only the third should be a nonzero exit.

Fixed as suggested, with one correction to the three-outcome split. "Positively contradicted by the destination" turns out not to be observable: under eventual consistency a read that reports nothing, and a read that fails, say exactly the same thing, which is that the destination has not caught up. Absence is never proof. So the real distinction is between a *write* that returned an error, which is a genuine failure, and a *read* that has not yet confirmed, which is not. A read-back error is therefore unconfirmed rather than failed, which is the one place the implementation is deliberately more conservative than the suggestion.

`Confirmation` polls six times over about sixty seconds, backing off 2-4-8-16-30, comfortably longer than the 30-45 seconds observed. `Outcome` carries an `unconfirmed` list alongside `confirmed` and `failed`; nothing unconfirmed is recorded, `is_complete` ignores it, and the text output says plainly that the steps were sent, are not visible yet, and should be re-checked with `eps youtube verify` before anything is retried.

Tests inject a zero-wait `Confirmation` with the same attempt count as production, and the fake destination can report the pre-write state for a given number of reads, so both the observed case (confirmed after propagation) and the exhausted window are covered without waiting.

Reproduction: upload any episode with captions and a thumbnail using `youtube upload --apply`, then run `youtube verify` after 30 seconds.

---

## F2 - The transcript family is named so that the validator cannot find it

- [x] **Fixed.** Artefact naming is now derived in one place, which strips the `.processed` infix.

The documented pipeline produces a captions file that `episode validate` reports as missing.

```
audio process <base>.mp4            -> <base>.processed.mp4
transcript extract <base>.processed.mp4 -> <base>.processed.wav
transcript transcribe <base>.processed.wav -> <base>.processed.srt (and .vtt/.txt/.json/.tsv)
```

`episode validate` then looks for `<base>.srt`:

```
- captions: missing (.../<base>.srt)
Findings:
- WARNING [missing-captions]: SRT captions are missing
```

The transcript basename is inherited from the input file, and the only input carrying processed audio is `<base>.processed.wav`. Transcribing the unprocessed master would give the right name but the wrong audio.

The existing channel archive uses `<base>.srt`, `<base>.wav` and so on with no `.processed.` infix, so the validator's expectation matches the established convention and the pipeline's output does not.

Worked around in the session by renaming the five transcript files plus the wav; validation then reported `Findings: none`.

Suggested fix: strip a `.processed` infix when deriving the transcript basename, or give `transcript transcribe` an explicit basename option. Either way `episode validate` and the emitted filenames must be decided in one place, since today they disagree.

Fixed by the first route, in one place: `paths::episode_base` derives the shared `<base>` and strips the infix, and `paths::artefact` names a sibling artefact from it. The [artefact contract](artefact-contract.md) already settled which names are canonical - extracted audio is `<base>.wav` and captions are `<base>.srt` - so the validator was right and the media commands were wrong.

`transcript transcribe` now distinguishes the name Whisper writes, which follows its input, from the name the family is published under, so transcribing `<base>.processed.wav` directly still yields `<base>.srt`. `audio process` also derives from the shared base, so reprocessing the upload master skips rather than producing `<base>.processed.processed.mp4`.

Nothing covered the pipeline end to end, which is how the disagreement survived. Two tests now do: one runs `audio process`, `transcript extract`, `transcript transcribe`, and `episode validate` in order and asserts the contract names and no `missing-captions` finding, and one transcribes the processed master directly. Both fail without the fix.

Reproduction: run the three commands above on any episode, then `episode validate`.

---

## F3 - Transcripts are not clamped to media duration, so trailing hallucinations survive

- [x] **Fixed.** Cues beyond the media are dropped outright; repeated cues are dropped once the audio under them measures silent.

Whisper emitted ten trailing cues over the silent tail of the episode, the last of them ending 29 seconds after the end of the media file.

Media duration was 1305.60 s (21:45.6). The transcript ran to 22:14.88, and `metadata chapters` duly reported `Transcript: 39 blocks, ending at 22:14.` Cues 224-233 were `Bye.` repeated eight times and `Thank you.` twice, two of them spanning 30 seconds each.

Measured independently: audio from 1255 s onward was digital silence at -91 dB mean and peak. Real speech ended at 1244.74 s. Every one of the ten cues sat over silence, and the final cue lay entirely beyond the end of the file.

This is a well-known Whisper failure mode on trailing silence, not a fault in the transport. But the artefact is published state, so the engine should not pass it through unexamined: the cues are wrong, they would ship as captions, and a downstream chapter generator reads them as content.

Cleaned by hand in the session across all five formats (233 -> 223 cues), after which chapters were regenerated from the corrected transcript.

Suggested fix: after transcription, drop cues starting at or after media duration, and trim a trailing run of short repeated identical cues whose span is silent. Report what was removed on stderr rather than doing it silently. Media duration is already available via ffprobe, which `doctor` confirms is present.

Fixed as suggested, with the two kinds of removal held to different standards of proof. A cue starting at or after the media duration cannot describe anything in the file, so it goes on arithmetic alone. A trailing run of repeated short phrases is only suspicion - the same text over real audio is someone saying it twice - so it is removed only once `volumedetect` measures its span at or below -60 dBFS. Where the audio is audible, or where the measurement cannot be taken, the cues are kept and the doubt is reported. A run covering every cue is treated as no run, because an empty transcript is worse than a suspicious one and the two cases cannot be told apart from the text.

Three further choices worth recording:

- **The whole family is corrected together.** Five transcripts disagreeing about where the episode ends would be worse than one that is too long. The correction happens while the family is still staged, so one that cannot be corrected consistently is never published at all.
- **Kept bytes are preserved.** Only a suffix is removed, so SRT numbering stays correct, the `WEBVTT` header survives, and Whisper's per-segment JSON fields are left as written rather than regenerated.
- **A failed measurement publishes rather than discards.** Transcription costs minutes to tens of minutes. Throwing away a finished transcript because a duration probe failed would be worse than publishing it unclamped with the limitation stated.

Reproduction: transcribe any episode with more than about 30 seconds of silence or an end card after the last speech.

---

## F4 - `thumbnail compose` has no `--force` and silently no-ops

- [x] **Fixed.** `--force` recomposes over a finished pair, matching `TaskArgs`.

Recomposing a thumbnail with a different frame or caption does nothing if the output already exists:

```
$ eps thumbnail compose <frames>/frame-02.jpg "inexcusable" --output <base>.thumbnail.png
Already done: <base>.thumbnail.png, <base>.thumbnail.svg
```

The message is accurate but the command is one an operator will repeatedly want to re-run, since choosing a frame and a caption is iterative by nature. The `metadata` tasks already carry `--force` for exactly this; `thumbnail compose` does not, so the only route is deleting the PNG and the SVG by hand.

Suggested fix: add `--force` to `thumbnail compose`, matching `TaskArgs`. Note that two files must be removed, so operators working around it will miss the SVG.

Fixed as suggested. Both members are now staged before either is published, because recomposing over a finished pair could otherwise replace the SVG and then fail to replace the PNG, leaving a pair that looks complete but whose caption and image disagree. That window did not matter while the only reachable case was composing from nothing.

---

## F5 - `episode mark-playlist` depends on state that a failed step would have written

- [x] **Fixed.** The unticked row is written at the point of the API call, so the repair path always has a line to tick.

`mark-playlist` requires the playlist to be present in the record already:

```
Error: no playlist entry mentioning '<ID>' in .../<base>.episode-data.md
```

This is correct on its own terms - R6 deliberately errors on an unknown playlist rather than inventing a line. The problem is the interaction with F1. The skeleton from `episode new` lists the configured standard playlists and a `- [ ] [TBD]` placeholder for topic playlists. The topic entry is written by a successful `youtube playlist` run. When that run reports a false failure, nothing is written, and the manual repair path is then refused because the entry it needs is missing.

The operator is left editing the Markdown by hand, which is precisely what these commands exist to avoid.

Fixing F1 removes the common trigger. Worth considering independently: when `youtube playlist --apply` targets a playlist named in channel configuration, it could add the entry to the record unticked at the point of the API call, leaving `mark-playlist` free to tick it once confirmed. That keeps the invariant that only confirmed facts are ticked, while ensuring the row the repair path needs exists.

Both were done. The independent fix is `Document::add_playlist`, called immediately after a successful `playlistItem insert` in both the upload and repair paths, and applied to any playlist rather than only configured ones: a topic playlist is the case that has no row, so restricting it to configured ones would fix nothing. The row is written unticked and only `mark_playlist` ever ticks, so R10's invariant holds - the row records that the playlist was asked for, not that the destination confirmed it.

Where `episode new` left a `[TBD]` checkbox, it is filled rather than left beside the real entry; otherwise the row joins the others rather than landing at the end of the section. A record that cannot be read, or has no playlist section, is not treated as an upload failure: the API call already succeeded, and the row is a convenience for recording rather than a fact about the destination.

`mark_playlist` still refuses to invent a line, which remains right when an operator names a playlist by hand.

Reproduction: add a video to a topic playlist that is not yet listed in the episode record, then attempt `episode mark-playlist`.

---

## F6 - An episode addressed as `.` was reported as invalid UTF-8

- [x] **Fixed.** The episode path is resolved before its basename is taken.

Found on 2026-10-10 while testing the README's own instructions, not in a production run.

Running `eps` from inside the episode folder is the normal case, but addressing that folder as `.` failed:

```
$ eps episode validate .
Error: episode directory name is not valid UTF-8
```

The path was never invalid. `Path::new(".").file_name()` is `None`, because `.` has no final component, and the `None` fell into the context message for a non-UTF-8 name. `..` failed the same way.

The same root cause degraded a case that did not error. Addressing an episode by a plain relative name from its parent directory reported `Stage: unknown` and therefore the wrong next action, because the lifecycle stage is read from the parent directory in the path, and a bare name has none.

Fixed by resolving the input with `std::path::absolute` before deriving the basename, which is the same thing `thumbnail::default_output` already did for a frame path. `.`, `..`, and bare relative names now all report the correct stage.

Worth noting as a class of fault rather than a one-off: three places had independently decided how to turn a user-supplied path into a name, and this is the second defect caused by that (see F2). Reproduction: `cd` into any episode folder and run `eps episode validate .`.

---

## F7 - `storage audit` and `cleanup plan` abort the whole stage on one episode with no metadata file

- [x] **Fixed.**

Found on 2026-10-12 running `eps storage audit --stage published` (and `edited`, `not-for-publishing`) against the real EDH back catalogue with `eps` built from `7b03e76`.

The back catalogue includes genuine episodes from before `<base>.episode-data.md` existed as a convention, plus a few `not-for-publishing` folders that were never fully set up. A single such folder anywhere in the scanned stage aborts the entire command with no output for any other episode in that stage:

```
$ eps storage audit --stage published
Error: episode metadata not found in .../episodes/published/2026.01.28-primis-phcsg-and-more-with-john-robinson
```

`in-progress` and `in-planning` happened to have metadata everywhere and audited cleanly; `published`, `edited`, and `not-for-publishing` each have at least one folder without it and produced zero findings instead of partial findings. The legacy shell/Python `tools/maintenance/edh-storage-audit` this is meant to replace tolerates missing metadata per-folder and still reports on everything else, so this is a real regression for adopting the native command on an established back catalogue, not just a cosmetic difference.

Expected: skip (and ideally report, e.g. on stderr or as a `skipped` list in JSON output) a folder with no metadata file, and continue auditing the rest of the stage, the same way a read-only reporting command should treat one bad input as a partial failure rather than a total one.

Reproduction: run `eps storage audit --stage <any>` against a workspace containing at least one dated episode folder with no `<base>.episode-data.md`.

---

## F8 - `youtube description` fails with an `etag` API error on every call

Found on 2026-10-21 running `eps youtube description <episode> --apply` against a real unlisted upload with `eps` built from `79e20e4`.

```
$ eps youtube description episodes/in-progress/2026.10.19-oli-evans-on-ods-fast-local-first-nhs-organisation-data --apply
Error: could not update the description for 8kazJK02ezk: Bad Request: {"error":{"code":400,"errors":[{"domain":"youtube.part","location":"part","locationType":"parameter","message":"'etag'","reason":"unknownPart"}],"message":"'etag'"}}
```

YouTube's API is rejecting the `videos.update` call because the `part` parameter list being sent includes `etag` as if it were a resource part name, rather than using the video resource's `etag` field for conditional-update semantics (If-Match) or omitting it. This looks like a `google-youtube3` request-building bug rather than anything wrong with the local description file. Not yet investigated further since `eps youtube upload` sets the description correctly at upload time, so this only blocks the narrower "patch the description of an already-uploaded video without re-uploading" path.

Reproduction: run `eps youtube description <episode-dir> --apply` against any already-uploaded video.

---

## F9 - The silence check behind the F3 clamp measures from the start of the file

- [ ] **Open.** Found 2026-11-17 on a real EDH episode; root cause reproduced on 2026-11-19 with a synthetic file.

`span_peak_dbfs` in `src/media.rs` passes `-ss` and `-to` after `-i`, which makes them output options. With output-side seeking, ffmpeg still decodes and filters the input from 0:00 and only discards frames afterwards, so `volumedetect` reports the peak of everything from the start of the file up to `-to`, not the peak of the span. Any speech before a suspected run of hallucinated cues therefore makes the span look audible, and the F3 clamp keeps the cues. In normal episodes speech always comes first, so the silence-confirmed removal path can effectively never succeed.

Production evidence: a 56:01 render whose audio was digital silence from 5:41 to the end (`silencedetect` at -60 dB found one unbroken span from 341.1 s to 3361.0 s; spot checks measured -91 dB mean). Whisper produced 100 cues of `Thank you.` from 6:29 to the end, and `transcript transcribe` reported `kept 100 repeated cue(s) from 6:29: the audio under them is not silent (-1.3 dBFS peak)`. That -1.3 dBFS peak belongs to the speech before 5:41.

Synthetic reproduction: 10 s of 440 Hz tone followed by 10 s of silence. `ffmpeg -i t.wav -ss 12 -to 20 -af volumedetect -f null -` reports `max_volume: -18.1 dB`; `ffmpeg -ss 12 -to 20 -i t.wav -af volumedetect -f null -` reports `max_volume: -91.0 dB`.

Suggested fix: move `-ss` and `-to` before `-i` (input seeking), or trim inside the filter graph with `atrim=start=..:end=..` ahead of `volumedetect`. Add a test against a real generated file with audible audio before a silent span, because the existing F3 tests did not exercise ffmpeg's seek semantics.

Related, not part of this defect: the render itself was silent because the editor project's media links pointed at a folder that had been moved to another lifecycle stage. That is an editing-tool problem rather than an `eps` fault, but a silence check on the edited master before transcription would have saved a wasted GPU run (see R37).

---

## F10 - Back-catalogue episodes filed under a year were inspected as stage `unknown`

- [x] **Fixed.** Found 2026-11-23 while checking GUI milestones against the real EDH workspace.

`episode list` finds published episodes filed one level deeper under a year directory (`published/2024/<base>`), but `episode inspect` took the stage from the folder's immediate parent only. All 31 year-filed EDH episodes were therefore reported as stage `unknown`, held to the strictest artefact expectation, and shown as "recorded as public, but the folder is in unknown". Promotion refused them because `unknown` has no stage to promote from; had the stage been recognised, its destination arithmetic (the folder's grandparent) would have produced `published/in-progress/<base>`.

Fixed at the shared boundary: `episode::stage_directory` finds the stage directory with or without a year level, and both inspection and promotion use it. A promoted year-filed episode lands directly in the destination stage; the year level is not kept. Covered by `back_catalogue_episodes_under_a_year_keep_their_stage`.

---

## F11 - A model that exited without reading its prompt killed eps silently

- [x] **Fixed.** Found 2026-12-20 reproducing two intermittent CI failures (`a_model_that_never_satisfies_the_contract_writes_nothing`, `an_empty_model_response_is_a_failure_not_an_artefact`).

The `cli` model provider wrote the prompt into the model's stdin pipe from a background thread. When the model exited before reading it, the write raised SIGPIPE, and because `eps` restores SIGPIPE's default action so that `eps ... | head` ends quietly, the signal killed `eps` mid-run with no error message and a non-zero exit. With a short prompt this was a race, which is why CI failed only occasionally. With a prompt larger than the pipe buffer (64 KB on Linux) it happened every time, so a real model CLI that rejects a bad key or model name without reading its input would have stopped a long generation without saying why.

The prompt now reaches the model through an unlinked temporary file, so there is no pipe to close and no writer thread. Covered by `a_model_that_fails_before_reading_its_prompt_is_reported`, which failed on every run before the fix, and `the_model_reads_its_prompt_on_standard_input`. The intermittent tests passed in 60 consecutive suite runs afterwards. No other command writes to a child process's stdin.

---

## F12 - A record field could be given a line break and forge the next field

- [x] **Fixed.** Found 2026-12-20 while designing the GUI's new-episode form.

`episode set`, YouTube reconciliation and `episode new` wrote field values (and the new episode's title and guest) into one `- **Label**: value` line without checking them. A value containing a line break ended the field early, and the text after it became a line of its own, which could read as another field (for example `Title=Real\n- **Video ID**: forged`).

Fixed at the shared boundary: `document::check_single_line` refuses any value containing a control character. `Document::set_field`, and so `set_or_add_field`, apply it before changing anything, and `episode new` applies it to the title and guest. Covered by `refuses_a_value_that_would_leave_its_line` and `refuses_titles_and_guests_that_would_break_the_record`.

---

## Not defects

Recorded so they are not re-reported.

**Diagnostic lines appearing in redirected artefacts.** `metadata` tasks print the model, attempt number, and any rejection reason to stdout alongside the generated text, so `eps metadata tags ... > file` captures them. This was initially mistaken for a stdout/stderr violation. It is not: `--output` writes the artefact alone, cleanly, and is the intended route. Shell redirection is simply the wrong way to call these commands. Worth a line in the command help, since the mistake is easy to make.

**True peak above ceiling after `audio process`.** Reported as `-1.2 dBTP (ceiling -1.5) over` on a correctly normalised file. The tool already explains this is encoder overshoot after measurement and advises against reprocessing. Correct behaviour.

**`transcription.device` defaulting to CPU.** Channel configuration, not an engine fault. Worth noting only that the difference on the test machine was about 1 minute 41 seconds on CUDA against an estimated 15-20 minutes on CPU for a 21-minute episode, so the default is expensive where a GPU is present.

**`metadata description` requiring `--transcript`.** Behaved as documented; the flag exists on `TaskArgs`. Initially misread from truncated help output.
