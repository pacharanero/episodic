#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Exercise the built workbench against an isolated synthetic channel."""

import json
import subprocess
import tempfile
import urllib.request
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[2]
EPS = ROOT / "target/debug/eps"
CAPTURES = ROOT / ".private/gui-captures"
CAPTURES.mkdir(parents=True, exist_ok=True)

with tempfile.TemporaryDirectory(prefix="eps-gui-") as temporary:
    workspace = Path(temporary)
    # A scripted model that answers each drafting prompt with a fixed post.
    model = workspace / "tools/scripted-model"
    model.parent.mkdir()
    model.write_text("""#!/usr/bin/env bash
prompt=$(cat)
case "$prompt" in
  *LinkedIn*) printf 'Careful human review still matters for interoperable records, even when the data moves cleanly between systems.\\n\\nFull episode linked in the comments.\\n' ;;
  *) printf 'Careful human review still matters for interoperable records.\\n' ;;
esac
""")
    model.chmod(0o755)
    (workspace / "prompts").mkdir()
    for task, platform in [("x-draft", "X"), ("linkedin-draft", "LinkedIn")]:
        (workspace / f"prompts/{task}.md").write_text(f"Write a {platform} post about {{{{title}}}}.\n\n{{{{transcript}}}}\n")
    config = workspace / "eps.toml"
    config.write_text(f"""[channel]
id = 'synthetic'
name = 'Synthetic production channel'
timezone = 'Europe/London'

[youtube]
channel_id = 'UCsyntheticsyntheticsynt'

[recording.vdo_ninja]
guest_url = 'https://vdo.ninja/?room=synthetic-room&push=guest'

[archive.forum]
topic_url = 'https://forum.invalid/t/archive/1'

[llm]
default_profile = 'scripted'

[llm.profiles.scripted]
provider = 'cli'
command = '{model}'
model = 'synthetic-model'
timeout_seconds = 30

[metadata.social.bluesky-draft]
max_characters = 300

[metadata.social.x-draft]
max_characters = 280
urls = 1
episode_link = 'end'

[metadata.social.linkedin-draft]
urls = 0
must_contain = 'Full episode linked in the comments.'
episode_link = 'first-comment'
""")

    def image(path, size, colours):
        path.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["magick", "-size", size, f"gradient:{colours}", str(path)], check=True)

    def eps(*args):
        return subprocess.run([str(EPS), "--config", str(config), *args], check=True, capture_output=True, text=True)

    for date, title, stage in [
        ("2026-11-21", "A long episode title about interoperable clinical records and careful human review", "in-progress"),
        ("2026-11-22", "Synthetic planning conversation", "in-planning"),
        ("2026-11-20", "Synthetic published discussion", "published"),
    ]:
        eps("episode", "new", date, title)
        # Use the filesystem rather than depending on the creation report's shape.
        folder = next((workspace / "episodes/in-planning").glob(date.replace("-", ".") + "-*"))
        if stage == "published":
            eps("episode", "set", str(folder), "Video ID=dQw4w9WgXcQ")
            draft = workspace / "draft.txt"
            draft.write_text("A synthetic conversation about careful review. #synthetic\nhttps://www.youtube.com/watch?v=dQw4w9WgXcQ\n")
            eps("episode", "set-draft", str(folder), "Bluesky", "--from-file", str(draft))
            draft.unlink()
            (folder / f"{folder.name}.srt").write_text(
                "1\n00:00:00,000 --> 00:00:04,000\nWelcome to a synthetic discussion about careful review.\n\n"
                "2\n00:00:45,000 --> 00:00:50,000\nInteroperable records still need careful human review.\n\n"
                "3\n00:01:30,000 --> 00:01:33,000\nThanks for listening.\n")
            (folder / f"{folder.name}.youtube-description.txt").write_text(
                "A synthetic conversation about careful human review.\n\nChapters\n0:00 Welcome\n0:45 Review\n")
        if stage != "in-planning":
            base = folder.name
            image(folder / f"{base}.thumbnail.png", "1280x720", "#09695d-#1f2933")
            for index, colours in enumerate(["#285c89-#f7f8f8", "#855600-#fff4dc", "#a52f35-#fceef0"], 1):
                image(folder / f"{base}.frames" / f"frame-{index:02}.jpg", "640x360", colours)
        if stage != "in-planning":
            eps("episode", "promote", str(folder), stage, "--force")
    (workspace / "episodes/in-planning/2026.11.23-missing-record").mkdir()
    before = {p.relative_to(workspace): p.read_bytes() for p in workspace.rglob("*") if p.is_file()}
    server = subprocess.Popen([str(EPS), "--config", str(config), "gui", "--assets", str(ROOT / "gui/dist")], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        url = server.stdout.readline().strip()
        assert url.startswith("http://127.0.0.1:"), "server must print a loopback URL"
        origin, token = url.split("#", 1)

        def read_api(path):
            request = urllib.request.Request(origin + path, headers={"Authorization": f"Bearer {token}"})
            with urllib.request.urlopen(request) as response:
                return json.load(response)

        def current_fingerprint():
            return read_api("api/fingerprint")["fingerprint"]
        # Mocked responses below speak the running server's API version.
        api_version = read_api("api/workspace")["api_version"]
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(executable_path="/usr/bin/chromium", args=["--no-sandbox"])
            context = browser.new_context(reduced_motion="reduce", permissions=["clipboard-read", "clipboard-write"])
            # Copy-and-open targets are external; answer them locally.
            context.route("https://forum.invalid/**", lambda route: route.fulfill(content_type="text/html", body="<title>Archive topic</title>"))
            context.route("https://www.linkedin.com/**", lambda route: route.fulfill(content_type="text/html", body="<title>LinkedIn</title>"))
            page = context.new_page()
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.goto(url)
            page.get_by_role("heading", name="Synthetic production channel").wait_for()
            # Thumbnails load through the token and must actually decode.
            page.wait_for_function("() => document.querySelectorAll('article.episode .card-thumbnail img').length === 2")
            page.wait_for_function("() => [...document.querySelectorAll('article.episode img')].every(img => img.complete && img.naturalWidth > 0)")
            card = page.locator("article.episode", has_text="Synthetic published discussion")
            assert card.locator("a[data-kind=youtube_watch]").get_attribute("href") == "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
            assert card.locator("a[data-kind=youtube_studio]").get_attribute("href") == "https://studio.youtube.com/video/dQw4w9WgXcQ/edit"
            assert page.get_by_role("link", name="Channel in YouTube Studio").get_attribute("href") == "https://studio.youtube.com/channel/UCsyntheticsyntheticsynt"
            assert page.locator(".milestone-strip").count() == 3

            def assert_colour_contrast():
                failures = page.evaluate("""() => {
                    const parse = value => {
                        const numbers = value.match(/[\\d.]+/g).map(Number);
                        return { rgb: numbers.slice(0, 3), alpha: numbers.length > 3 ? numbers[3] : 1 };
                    };
                    // Translucent backgrounds (hover tints) are blended over what is behind them.
                    const backdrop = node => {
                        const layers = [];
                        for (let element = node; element; element = element.parentElement) {
                            const layer = parse(getComputedStyle(element).backgroundColor);
                            if (layer.alpha > 0) layers.push(layer);
                            if (layer.alpha >= 1) break;
                        }
                        return layers.reverse().reduce((under, layer) => under.map((v, i) => layer.rgb[i] * layer.alpha + v * (1 - layer.alpha)), [255, 255, 255]);
                    };
                    const luminance = values => values.map(v => {
                        v /= 255;
                        return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
                    }).reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
                    const failures = [];
                    for (const node of document.querySelectorAll('.stage h3, .status, .muted, .brand, footer, input, .timestamp, mark, button:not(:disabled):not([data-disabled])')) {
                        const style = getComputedStyle(node);
                        const background = backdrop(node);
                        const colours = [style.color];
                        if (node.matches('input')) colours.push(getComputedStyle(node, '::placeholder').color);
                        for (const colour of colours) {
                            const a = luminance(parse(colour).rgb), b = luminance(background);
                            const ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
                            if (ratio < 4.5) failures.push(`${node.textContent || 'input'}: ${ratio.toFixed(2)} (${colour} on rgb(${background.map(Math.round).join(', ')}))`);
                        }
                    }
                    return failures;
                }""")
                assert not failures, f"Text contrast below 4.5:1: {failures}"

            assert_colour_contrast()
            for width, height, name in [(1440, 900, "desktop"), (768, 1024, "tablet"), (390, 844, "phone"), (720, 450, "reflow")]:
                page.set_viewport_size({"width": width, "height": height})
                assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), f"overflow at {name}"
                page.screenshot(path=str(CAPTURES / f"{name}.png"), full_page=True)
            page.set_viewport_size({"width": 1440, "height": 900})
            page.locator("article.episode").first.hover()
            assert_colour_contrast()
            page.screenshot(path=str(CAPTURES / "hover.png"), full_page=True)
            page.mouse.move(0, 0)
            cdp = context.new_cdp_session(page)
            for deficiency in ["deuteranopia", "protanopia", "tritanopia", "achromatopsia"]:
                cdp.send("Emulation.setEmulatedVisionDeficiency", {"type": deficiency})
                page.screenshot(path=str(CAPTURES / f"{deficiency}.png"), full_page=True)
            cdp.send("Emulation.setEmulatedVisionDeficiency", {"type": "none"})
            page.keyboard.press("Tab")
            assert page.get_by_role("link", name="Skip to episodes").evaluate("node => node === document.activeElement")
            page.keyboard.press("Enter")
            page.get_by_role("button", name="Channel", exact=True).click()
            page.get_by_role("dialog").get_by_role("cell", name="synthetic-model").wait_for()
            page.keyboard.press("Escape")
            # The bundle drops its libraries' licence comments, so the footer
            # links to the notices the build collected.
            with context.expect_page() as opened:
                page.get_by_role("link", name="Third-party licences").click()
            licences = opened.value
            licences.wait_for_load_state()
            assert "## react - " in licences.locator("body").inner_text(), "licences must list the bundled libraries"
            licences.close()
            page.get_by_role("textbox", name="Find an episode").fill("published discussion")
            assert page.locator("article.episode").count() == 1
            page.locator(".card-open").click()
            page.get_by_role("heading", name="Artefacts", exact=True).wait_for()
            assert page.get_by_role("link", name="Watch on YouTube").first.get_attribute("href") == "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
            assert page.locator(".milestone-list li").count() == 11
            page.locator(".frames").scroll_into_view_if_needed()
            page.wait_for_function("() => document.querySelectorAll('.frames img').length === 3 && [...document.querySelectorAll('.frames img, .thumbnail-large img')].every(img => img.naturalWidth > 0)")
            compose = page.get_by_role("link", name="Compose on Bluesky")
            assert compose.get_attribute("href").startswith("https://bsky.app/intent/compose?text=A%20synthetic%20conversation")
            page.get_by_text("/ 300 characters", exact=False).wait_for()
            assert page.get_by_role("link", name="Compose on LinkedIn").count() == 0, "LinkedIn has no documented prefill"
            assert_colour_contrast()
            page.screenshot(path=str(CAPTURES / "episode.png"), full_page=True)

            def clipboard():
                page.bring_to_front()
                return page.evaluate("() => navigator.clipboard.readText()")

            # Copy and open: the text reaches the clipboard before the page opens.
            for button, opened in [("Copy and open topic", "https://forum.invalid/t/archive/1"),
                                   ("Copy and open LinkedIn", "https://www.linkedin.com/feed/?shareActive=true")]:
                with context.expect_page() as popup:
                    page.get_by_role("button", name=button).click()
                popup.value.wait_for_load_state()
                assert popup.value.url == opened, popup.value.url
                popup.value.close()
                assert clipboard() == "Synthetic published discussion\n\nhttps://www.youtube.com/watch?v=dQw4w9WgXcQ"
            page.get_by_text("Copied. Paste it into the page that opened.").first.wait_for()
            page.get_by_role("button", name="Copy link: Watch on YouTube").click()
            assert clipboard() == "https://www.youtube.com/watch?v=dQw4w9WgXcQ"

            # The transcript loads on request, links into the video and filters.
            page.get_by_role("button", name="Show transcript").click()
            passages = page.get_by_role("list", name="Transcript passages")
            passages.locator("li").nth(2).wait_for()
            assert passages.get_by_role("link", name="Watch from 0:45 on YouTube").get_attribute("href") == "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=45s"
            page.get_by_text("3 passages, ending at 1:33", exact=False).wait_for()
            page.get_by_role("textbox", name="Find in transcript").fill("CAREFUL")
            page.get_by_text("2 of 3 passages match", exact=False).wait_for()
            assert passages.locator("mark").count() == 2
            assert_colour_contrast()
            passages.scroll_into_view_if_needed()
            page.screenshot(path=str(CAPTURES / "transcript.png"))
            page.get_by_role("button", name="Hide transcript").click()
            page.set_viewport_size({"width": 390, "height": 844})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), "episode overflows on a phone"
            page.screenshot(path=str(CAPTURES / "episode-phone.png"), full_page=True)
            page.set_viewport_size({"width": 1440, "height": 900})
            page.get_by_role("button", name="Enlarge frame-02.jpg").click()
            page.get_by_role("dialog").locator("img").wait_for()
            page.keyboard.press("Escape")
            page.get_by_role("button", name="Preview Show notes").click()
            page.get_by_role("dialog").locator("pre.preview").wait_for()
            page.screenshot(path=str(CAPTURES / "preview.png"))
            page.keyboard.press("Escape")
            page.get_by_role("button", name="Episodes", exact=True).click()
            page.get_by_role("textbox", name="Find an episode").fill("no match")
            assert page.locator("article.episode").count() == 0
            page.get_by_role("textbox", name="Find an episode").fill("")

            # Everything above was read-only. Now change the workspace from
            # outside the browser and expect the board to follow.
            after = {p.relative_to(workspace): p.read_bytes() for p in workspace.rglob("*") if p.is_file()}
            assert before == after, "read-only browser workflow must not alter the workspace"
            eps("episode", "new", "2026-11-24", "Arrived while watching")
            page.get_by_role("button", name="Arrived while watching").wait_for(timeout=15000)

            # Local steps preview a dry run first and run only from their named
            # button. Real FFmpeg on generated media: a short edited master,
            # and a ten-minute recording that is still processing when cancelled.
            folder = next((workspace / "episodes/in-progress").iterdir())
            base = folder.name
            master = folder / f"{base}.processed.mp4"
            subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=4", "-f", "lavfi", "-i", "color=c=0x09695d:s=320x180:d=4",
                            "-shortest", "-pix_fmt", "yuv420p", str(folder / f"{base}.mp4")], check=True)
            subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=220:duration=600", str(folder / "camera-a.wav")], check=True)
            page.get_by_role("textbox", name="Find an episode").fill("interoperable")
            page.locator(".card-open").click()
            section = page.locator("section", has=page.get_by_role("heading", name="Upload master"))
            edited = section.get_by_role("radio", name=f"{base}.mp4")
            edited.wait_for()
            assert edited.is_checked(), "the edited master is preselected"
            section.get_by_role("radio", name="camera-a.wav").check()
            section.get_by_role("button", name="Preview processing").click()
            section.get_by_text("Dry run").wait_for()
            section.get_by_text("by two-pass loudness normalisation", exact=False).wait_for()
            section.get_by_role("button", name="Process audio").click()
            section.get_by_text("Running", exact=True).wait_for()
            assert_colour_contrast()
            page.screenshot(path=str(CAPTURES / "processing.png"), full_page=True)
            section.get_by_role("button", name="Cancel processing").click()
            section.get_by_text("Cancelled", exact=True).wait_for()
            assert not master.exists(), "a cancelled job leaves no upload master"
            section.get_by_role("button", name="Preview again").click()
            section.get_by_role("radio", name=f"{base}.mp4").check()
            section.get_by_role("button", name="Preview processing").click()
            section.get_by_role("button", name="Process audio").click()
            section.get_by_text("Done", exact=True).wait_for(timeout=60000)
            section.get_by_text("LUFS", exact=False).wait_for()
            assert master.exists()
            page.screenshot(path=str(CAPTURES / "processed.png"), full_page=True)
            # Every post links to the video, so none is drafted or recorded before upload.
            for button in ["Preview drafting", "Record the post"]:
                assert page.get_by_role("button", name=button).count() == 0, f"{button} offered before upload"

            page.get_by_role("button", name="Episodes", exact=True).click()
            page.get_by_role("textbox", name="Find an episode").fill("")
            page.get_by_role("button", name="New episode").click()
            dialog = page.get_by_role("dialog", name="New episode")
            dialog.get_by_role("button", name="Preview").wait_for()
            assert dialog.get_by_role("button", name="Preview").is_disabled()
            dialog.get_by_label("Episode date").fill("2026-12-21")
            dialog.get_by_label("Title").fill("Rural health records")
            dialog.get_by_label("Guest").fill("Dr Example Guest")
            dialog.get_by_label("Title").press("Enter")
            dialog.get_by_text("Dry run").wait_for()
            # Enter previews again; only the named button creates.
            dialog.get_by_label("Title").press("Enter")
            dialog.get_by_role("button", name="Create episode").wait_for()
            created = lambda: list((workspace / "episodes/in-planning").glob("2026.12.21-*"))
            assert not created(), "a preview must not create anything"
            assert_colour_contrast()
            page.screenshot(path=str(CAPTURES / "new-episode.png"))
            dialog.get_by_role("button", name="Create episode").click()
            dialog.get_by_text("Done", exact=True).wait_for()
            assert len(created()) == 1
            page.set_viewport_size({"width": 390, "height": 844})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), "dialog overflows on a phone"
            page.screenshot(path=str(CAPTURES / "new-episode-phone.png"))
            page.set_viewport_size({"width": 1440, "height": 900})
            dialog.get_by_role("button", name="Open episode").click()
            page.get_by_role("heading", name="Rural health records").wait_for()

            page.get_by_role("button", name="Jobs").click()
            drawer = page.get_by_role("dialog", name="Jobs")
            jobs = drawer.locator("li.job")
            jobs.first.get_by_role("heading", name="New episode: Rural health records").wait_for()
            assert jobs.count() == 3
            jobs.nth(1).get_by_role("button", name="Show log").click()
            jobs.nth(1).get_by_text("Measuring loudness", exact=False).wait_for()
            assert_colour_contrast()
            page.screenshot(path=str(CAPTURES / "jobs.png"))
            page.keyboard.press("Escape")

            # Renaming: the dry run lists every name it changes, warns about
            # an editor project whose links the rename breaks, and the
            # episode stays on view under its new name.
            planned = created()[0]
            (planned / f"{planned.name}.kdenlive").write_text(f'<producer resource="{planned.name}.mp4"/>\n')
            page.get_by_role("button", name="Rename", exact=True).click()
            dialog = page.get_by_role("dialog", name="Rename episode")
            assert dialog.get_by_role("button", name="Preview").is_disabled(), "nothing changed yet"
            dialog.get_by_label("Title").fill("Rural health records in practice")
            dialog.get_by_label("Title").press("Enter")
            dialog.get_by_text("Dry run").wait_for()
            dialog.get_by_text("Names before and after").click()
            renamed = workspace / "episodes/in-planning/2026.12.21-rural-health-records-in-practice"
            assert not renamed.exists(), "a preview must not rename anything"
            assert_colour_contrast()
            page.screenshot(path=str(CAPTURES / "rename.png"))
            dialog.get_by_text("relink them in the editor", exact=False).wait_for()
            dialog.get_by_role("button", name="Rename episode").scroll_into_view_if_needed()
            page.screenshot(path=str(CAPTURES / "rename-warning.png"))
            page.set_viewport_size({"width": 390, "height": 844})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), "rename dialog overflows on a phone"
            page.set_viewport_size({"width": 1440, "height": 900})
            dialog.get_by_role("button", name="Rename episode").click()
            dialog.get_by_text("Done", exact=True).wait_for()
            assert renamed.is_dir()
            dialog.locator(".action-flow").get_by_role("button", name="Close").click()
            page.get_by_role("heading", name="Rural health records in practice").wait_for()
            page.get_by_role("button", name="Episodes", exact=True).click()

            # Publicity: posts drafted into the record after a dry run that
            # names the model, then a post recorded once published by hand.
            page.get_by_role("textbox", name="Find an episode").fill("published discussion")
            page.locator(".card-open").click()
            published = next((workspace / "episodes/published").iterdir())
            record = published / f"{published.name}.episode-data.md"
            x = page.locator(".publicity[data-platform='x']")
            x.get_by_role("button", name="Preview drafting").click()
            x.get_by_text("Dry run").wait_for()
            x.get_by_text("synthetic-model", exact=True).wait_for()
            x.get_by_text("on its own line after the post", exact=False).wait_for()
            assert "Careful human review" not in record.read_text(), "a dry run asks no model"
            x.scroll_into_view_if_needed()
            assert_colour_contrast()
            page.screenshot(path=str(CAPTURES / "drafting.png"))
            x.get_by_role("button", name="Draft the X post").click()
            x.get_by_text("Wrote the X draft.").wait_for(timeout=30000)
            x.locator(".publicity-text").get_by_text("https://youtu.be/dQw4w9WgXcQ", exact=False).wait_for()
            assert "Careful human review still matters for interoperable records.\n\nhttps://youtu.be/dQw4w9WgXcQ" in record.read_text()

            linkedin = page.locator(".publicity[data-platform='linkedin']")
            linkedin.get_by_role("button", name="Preview drafting").click()
            linkedin.get_by_role("button", name="Draft the LinkedIn post").click()
            linkedin.get_by_text("Wrote the LinkedIn draft.").wait_for(timeout=30000)
            linkedin.get_by_role("button", name="Copy comment").click()
            assert clipboard() == "https://youtu.be/dQw4w9WgXcQ"
            # Replacing a draft is its own, labelled step.
            linkedin.get_by_role("button", name="Draft again").click()
            linkedin.get_by_role("button", name="Preview a new draft").click()
            linkedin.get_by_text("This replaces the draft in the record", exact=False).wait_for()
            linkedin.get_by_role("button", name="Replace the LinkedIn draft").wait_for()

            forum = page.locator(".publicity[data-platform='forum archive']")
            forum.get_by_role("button", name="Preview drafting").click()
            forum.locator(".plan pre.preview").get_by_text("### Title", exact=False).wait_for()
            forum.get_by_role("button", name="Draft the Forum Archive post").click()
            forum.get_by_text("Wrote the Forum Archive draft.").wait_for(timeout=30000)
            assert "### Video\n\nhttps://www.youtube.com/watch?v=dQw4w9WgXcQ" in record.read_text()

            x.get_by_role("button", name="Record the post").click()
            address = x.get_by_label("Address of the X post")
            assert address.evaluate("node => node === document.activeElement"), "focus follows the opened form"
            address.fill("https://x.com/synthetic/status/1")
            address.press("Enter")
            x.get_by_text("Post URL: https://x.com/synthetic/status/1", exact=False).wait_for()
            assert "https://x.com/synthetic/status/1" not in record.read_text(), "Enter previews and never runs"
            x.get_by_role("button", name="Record the X post").click()
            x.get_by_role("link", name="View post").wait_for(timeout=30000)
            assert "- **Post URL**: https://x.com/synthetic/status/1" in record.read_text()
            page.locator(".tools").scroll_into_view_if_needed()
            assert_colour_contrast()
            page.screenshot(path=str(CAPTURES / "publicity.png"), full_page=True)
            page.set_viewport_size({"width": 390, "height": 844})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth"), "publicity overflows on a phone"
            page.screenshot(path=str(CAPTURES / "publicity-phone.png"), full_page=True)
            page.set_viewport_size({"width": 1440, "height": 900})
            page.get_by_role("button", name="Episodes", exact=True).click()
            page.get_by_role("textbox", name="Find an episode").fill("")

            page.route("**/api/workspace", lambda route: route.fulfill(status=500, body="Unavailable"))
            page.get_by_role("button", name="Refresh", exact=True).click()
            page.get_by_role("alert").wait_for()
            page.screenshot(path=str(CAPTURES / "error.png"), full_page=True)
            page.unroute("**/api/workspace")
            page.route("**/api/workspace", lambda route: route.fulfill(content_type="application/json", body=json.dumps({"api_version": api_version, "channel": {"name": "Empty channel", "id": "empty"}, "channel_links": [], "models": [], "actions": [], "episodes": [], "stages": [], "fingerprint": current_fingerprint()})))
            page.get_by_role("button", name="Refresh", exact=True).click()
            page.get_by_text("No episode folders yet.", exact=False).wait_for()
            page.screenshot(path=str(CAPTURES / "empty.png"), full_page=True)

            # A page and server from different builds must say so, not blank.
            page.unroute("**/api/workspace")
            page.route("**/api/workspace", lambda route: route.fulfill(content_type="application/json", body=json.dumps({"channel": {"name": "Old", "id": "old"}, "models": [], "episodes": [], "stages": []})))
            page.get_by_role("button", name="Refresh", exact=True).click()
            page.get_by_text("come from different builds", exact=False).wait_for()
            # Any render failure lands on the error boundary, with a way out.
            page.unroute("**/api/workspace")
            broken = {"api_version": api_version, "channel": {"name": "Broken", "id": "b"}, "channel_links": [], "models": [], "actions": [], "stages": ["in-planning"], "fingerprint": current_fingerprint(),
                      "episodes": [{"entry": {"base": "2026.01.01-x", "path": "/x", "stage": "in-planning", "date": "2026-01-01"}, "report": None, "error": None, "frames": [], "thumbnail": None, "sources": []}]}
            page.route("**/api/workspace", lambda route: route.fulfill(content_type="application/json", body=json.dumps(broken)))
            page.get_by_role("button", name="Refresh", exact=True).click()
            page.get_by_text("could not display this view", exact=False).wait_for()
            assert page.get_by_role("button", name="Reload").is_visible()
            page.screenshot(path=str(CAPTURES / "crashed.png"))
            errors[:] = [error for error in errors if "reading 'youtube'" not in error]
            assert not errors, errors
            browser.close()
        print("Browser smoke passed; screenshots saved under .private/gui-captures/")
    finally:
        server.terminate()
        server.wait(timeout=10)
