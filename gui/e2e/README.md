# Browser smoke test

Prerequisites: the Python `playwright` package, Chromium at `/usr/bin/chromium`, and FFmpeg and ImageMagick on the path. No production workspace or credentials are used. The test creates a temporary synthetic channel and starts the debug binary, then stops it and removes the fixture. Screenshots remain under the ignored `.private/gui-captures/` directory.

```bash
cargo build
npm --prefix gui run build
python gui/e2e/smoke.py
```

Coverage: populated board, long titles, missing record, episode findings, safe recorded-video links, channel modal, the footer's licences link, filtering, error with stale-data warning, keyboard entry and modal dismissal, reduced motion, phone/tablet/desktop and a half-width reflow viewport. The workspace file bytes must remain unchanged through the read-only part. Then the local steps: processing audio with real FFmpeg on generated media, cancelled once and run once, and a new episode created through its dialog, where Enter previews but never creates. The jobs drawer must list all three. The new episode is then renamed with an editor project in its folder: the dry run lists every name and warns about the project above the run button, a preview renames nothing, and the episode view follows the episode to its new name. Then publicity, with a scripted model: X and LinkedIn drafts written into the record after a dry run naming the model, the LinkedIn first comment copied, a replacement draft previewed behind its own button, the archive post built, and the X post recorded, where Enter again only previews. An episode with no video offers neither drafting nor recording. Text and enabled buttons must reach 4.5:1 contrast, with translucent backgrounds blended. The half-width check is a 200% reflow proxy, not a claim of manual browser-zoom or full WCAG conformance. The smoke test serves `gui/dist` with `--assets`; the frontend built into `eps` is covered by `gui_serves_the_frontend_built_into_eps` in `tests/gui.rs`. Real-workspace acceptance remains R33 work.
