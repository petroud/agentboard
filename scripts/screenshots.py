#!/usr/bin/env python3
"""Take the pictures in docs/images again: scripts/screenshots.py

It starts `agentboard demo`, opens it in a browser that nobody sees, and writes every picture the
docs use: light, dark, phone, and the short animation in the README. Run it after a change to the
web UI, look at the result, and commit what changed.

You need Python 3.9 or newer, and once:

    pip install playwright pillow
    playwright install chromium        # or point --browser at a Chromium or Chrome you have

It builds the program with cargo first. With --agentboard PATH it uses that one instead, and
`--only talk rules` takes just those. Nothing leaves this machine: the board, its sign-in and the
Slack it talks to are all made up and gone afterwards.
"""

import argparse
import base64
import html
import http.server
import io
import json
import os
import re
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from PIL import Image, ImageChops, ImageColor, ImageDraw
from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent.parent
SCALE = 1.5  # sharp on a dense screen, and still small
QUESTION = "Should search show products we no longer sell?"
CHOICES = ["Hide them", "Show them last"]
LINE = {"light": "#D5D3DE", "dark": "#3B3945"}  # around each picture


# ---- what the pictures show ----


def stills(s):
    """Every still picture. They are taken in this order, because some change the board."""
    s.page("board", "#/", 1380, 760, open="Search no longer flickers", dark=True)
    s.page("home", "#/", 1100, below=".finished")
    s.part("task", "#/", ".drawer", 1000, 640, open="Search no longer flickers")
    s.page("talk", "#/talk", 1100, 750, open="Is the api schema frozen", dark=True)
    s.page("activity", "#/activity", 1100, below=".day ol")
    s.page("rules", "#/rules", 1100, below=".view.rules li:nth-child(6)", dark=True)
    s.page("projects", "#/setup/projects", 1100, below=".view.setup > *:last-child")
    s.phones("phone", 390, 760)

    def invite(page):
        page.get_by_label("Note (optional)").fill("for Zoe")
        page.get_by_role("button", name="Create invite").click()
        page.get_by_text("Send one of these").wait_for()

    def key(page):
        page.get_by_label("Key name").fill("build server")
        page.get_by_role("button", name="Create a key").click()
        page.get_by_text("It is shown only now").wait_for()
        page.reload()  # the key itself has no business in a picture
        page.get_by_role("button", name="Codex").click()

    s.page("people", "#/setup/people", 1100, below=".view.setup > *:last-child", then=invite)
    s.page("agents", "#/setup/agents", 1100, below=".view.setup > *:last-child", then=key)
    s.page("slack", "#/setup/chat", 1100, below=".view.setup > *:last-child", then=connect_slack)

    s.invited("join", "Bob", "Join the board")

    # The question that is waiting on the demo board gets its answer, and the agent goes on.
    s.answer("Refund orders from before 2024 too?", "Leave them out")
    s.agent("codex", "inbox")
    s.agent("codex", "progress", "api#140", "Refunds from before 2024 show support a message instead, api#144")
    s.part("answered", "#/", ".drawer", 1000, 670, open="Refunds arrive the same day")


def connect_slack(page):
    slack = page.locator("article.panel").filter(has=page.get_by_role("heading", name="Slack"))
    slack.get_by_label("Slack bot token").fill("made-up")
    slack.get_by_role("button", name="Check and connect").click()
    slack.get_by_label("Project").select_option(label="Website")
    slack.get_by_label("Channel").select_option(label="#website")
    slack.get_by_role("button", name="Add channel").click()
    slack.get_by_text("Not used yet").wait_for()
    for _ in range(20):  # until the board has looked into the channel for the first time
        page.reload()
        settle(page)
        if slack.get_by_text("Working").count():
            return
        page.wait_for_timeout(1000)


def animation(s):
    """The README's animation: an agent asks in its terminal, a person taps an answer, it goes on."""
    width, height = 1000, 424
    page = s.open("#/p/website", width, height)
    page.locator(".ticket").first.wait_for()
    shot = lambda: page.screenshot()
    quiet = shot()

    asked = ["ask", QUESTION, "--options", ",".join(CHOICES), "--task", "web#123", "--wait", "10m"]
    agent = s.agent_starts("claude", *asked)
    button = page.get_by_role("button", name=CHOICES[0])
    button.wait_for()
    settle(page)
    waiting = shot()
    first_line = agent.stderr.readline().rstrip()

    box = button.bounding_box()
    target = (box["x"] + box["width"] * 0.62, box["y"] + box["height"] * 0.6)
    page.mouse.move(*target)
    page.wait_for_timeout(200)
    pointed = shot()
    button.click()
    page.locator(".toast").wait_for()
    button.wait_for(state="detached")
    page.mouse.move(width / 2, height - 5)
    settle(page)
    done = shot()
    page.locator(".toast").evaluate("t => t.remove()")
    after = shot()
    answer = agent.communicate(timeout=20)[0].rstrip()
    page.close()

    typed = f'agentboard ask "{QUESTION}" \\\n    --options "{",".join(CHOICES)}" --task web#123 --wait 10m'
    start = (width * 0.55, height - 40)
    glide = [ease(i / 7) for i in range(1, 8)]
    frames = [(900, "", quiet, None)]
    frames += [(90, typed[:n], quiet, None) for n in range(6, len(typed), 6)]
    frames += [(500, typed, quiet, None)]
    said = f"{typed}\n<i>{html.escape(first_line)}</i>"
    frames += [(1500, said, waiting, None)]
    for t in glide:
        at = tuple(a + (b - a) * t for a, b in zip(start, target))
        frames.append((50, said, waiting, at))
    frames += [(550, said, pointed, target), (120, said, pointed, (*target, True))]
    told = f"{said}\n<b>{html.escape(answer)}</b>"
    frames += [(700, said, done, target), (1300, told, done, None), (2500, told, after, None)]

    stage = s.browser.new_page(viewport={"width": width, "height": height + 132}, device_scale_factor=SCALE)
    stage.set_content(STAGE)
    pictures = []
    for _, text, board, pointer in frames:
        safe = text if "<i>" in text else html.escape(text)
        stage.evaluate("([t, b, p]) => show(t, b, p)", [safe, base64.b64encode(board).decode(), pointer])
        pictures.append(Image.open(io.BytesIO(stage.screenshot())).convert("RGB"))
    stage.close()
    save_gif(s.out / "question.gif", pictures, [f[0] for f in frames])


STAGE = """<!doctype html><style>
  * { box-sizing: border-box; margin: 0 }
  #term { height: 132px; padding: 15px 20px; background: #1A1920; color: #ECEBF1; white-space: pre-wrap;
          font: 14.5px/1.72 ui-monospace, Menlo, "DejaVu Sans Mono", monospace; font-variant-ligatures: none }
  #term::before { content: "$ "; color: #B6A1FF }
  #term i { font-style: normal; color: #A3A1AF }
  #term b { font-weight: 400; color: #C9BAFF }
  #board { display: block; width: 100% }
  #hand { position: absolute; width: 22px; filter: drop-shadow(0 1px 1px rgb(0 0 0 / .3)) }
  #hand.down { scale: .86 }
</style><div id="term"></div><img id="board">
<svg id="hand" viewBox="0 0 22 26"><path d="M2 2v18.500l4.800-4.400 3.200 7.400 3.700-1.600-3.200-7.200h6.600z"
  fill="#1A1920" stroke="#fff" stroke-width="1.600" stroke-linejoin="round"/></svg>
<script>
  const el = id => document.getElementById(id);
  async function show(text, board, at) {
    el('term').innerHTML = text;
    el('board').src = 'data:image/png;base64,' + board;
    await el('board').decode();
    el('hand').style.display = at ? '' : 'none';
    if (at) Object.assign(el('hand').style, { left: at[0] - 2 + 'px', top: at[1] + 130 + 'px' });
    el('hand').className.baseVal = at && at[2] ? 'down' : '';
  }
</script>"""


def ease(t):
    return 1 - (1 - t) ** 3


# ---- the studio ----


class Studio:
    def __init__(self, browser, base, state, home, program, out, only):
        self.browser, self.base, self.state, self.home = browser, base, state, home
        self.program, self.out, self.only = program, out, only

    def wants(self, name):
        return not self.only or name in self.only

    def open(self, path, width, height, scheme="light", **more):
        context = self.browser.new_context(
            viewport={"width": width, "height": height},
            color_scheme=scheme,
            storage_state=self.state,
            device_scale_factor=SCALE,
            reduced_motion="reduce",
            timezone_id=early_afternoon(),
            locale="en-GB",
            **more,
        )
        page = context.new_page()
        page.set_default_timeout(10_000)
        page.on("pageerror", lambda e: print(f"  the page has an error: {e}"))
        page.goto(f"{self.base}/{path}")
        page.locator("main .view h1").wait_for()
        settle(page)
        return page

    def visit(self, path, width, height, scheme, open, then, **more):
        page = self.open(path, width, height, scheme, **more)
        if open:
            page.get_by_role("link", name=re.compile(re.escape(open))).last.click()
            page.locator(".msgs li").first.wait_for()
        if then:
            then(page)
            page.locator(".toast").evaluate_all("all => all.forEach(t => t.remove())")
        settle(page)
        return page

    def page(self, name, path, width, height=900, *, below=None, open=None, then=None, dark=False):
        """The whole window, or as much of it as shows everything down to `below`."""
        if not self.wants(name):
            return
        for scheme in ["light", "dark"] if dark else ["light"]:
            page = self.visit(path, width, height, scheme, open, then)
            if below:
                # At 686 the bar on the left fits too.
                bottom = page.locator(below).first.evaluate("e => e.getBoundingClientRect().bottom + scrollY")
                page.set_viewport_size({"width": width, "height": max(686, round(bottom) + 26)})
                settle(page)
            self.save(f"{name}-dark" if scheme == "dark" else name, page.screenshot(), scheme)
            page.context.close()

    def part(self, name, path, element, width, height, *, open=None, then=None):
        """One piece of the page."""
        if not self.wants(name):
            return
        page = self.visit(path, width, height, "light", open, then)
        self.save(name, page.locator(element).first.screenshot(), "light")
        page.context.close()

    def invited(self, name, who, button):
        """What someone sees who opens an invite."""
        if not self.wants(name):
            return
        page = self.open("#/setup/people", 1100, 900)
        page.get_by_role("button", name="Create invite").click()
        link = page.locator(".fresh-secret pre").first.inner_text()
        page.context.close()
        page = self.browser.new_page(
            viewport={"width": 620, "height": 560}, device_scale_factor=SCALE, timezone_id=early_afternoon(), locale="en-GB"
        )
        page.goto(f"{self.base}/join{link[link.index('#'):]}")
        page.get_by_label("Your name").fill(who)
        page.get_by_role("button", name=button).hover()
        page.evaluate("document.activeElement.blur()")
        settle(page)
        self.save(name, page.screenshot(), "light")
        page.close()

    def phones(self, name, width, height):
        """Two phones next to each other: the board, and a task."""
        if not self.wants(name):
            return
        gap = round(36 * SCALE)
        sheet = None
        for i, open in enumerate([None, "Search no longer flickers"]):
            page = self.visit("#/", width, height, "light", open, None, is_mobile=True, has_touch=True)
            one = rounded(Image.open(io.BytesIO(page.screenshot())), 26, "light")
            sheet = sheet or Image.new("RGBA", (one.width * 2 + gap, one.height))
            sheet.paste(one, (i * (one.width + gap), 0))
            page.context.close()
        save_png(self.out / f"{name}.png", sheet, "light")

    def save(self, name, png, scheme):
        save_png(self.out / f"{name}.png", rounded(Image.open(io.BytesIO(png)), 10, scheme), scheme)

    def answer(self, question, choice):
        page = self.open("#/", 1100, 700)
        card = page.locator(".need").filter(has_text=question)
        if card.count():
            card.get_by_role("button", name=choice).click()
            card.wait_for(state="detached")
        page.context.close()

    def agent_starts(self, agent, *args):
        """Run a command as one of Ada's agents on the demo board."""
        env = clean_env(
            AGENTBOARD_HOME=self.home,
            AGENTBOARD_PERSON="ada",
            AGENTBOARD_AGENT=agent,
            AGENTBOARD_SESSION=f"demo-ada-{agent}",
        )
        return subprocess.Popen(
            [self.program, *args], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
        )

    def agent(self, agent, *args):
        p = self.agent_starts(agent, *args)
        _, err = p.communicate(timeout=20)
        if p.returncode:
            raise SystemExit(f"agentboard {args[0]} failed: {err}")


def settle(page):
    """Fonts are there, what was asked for has arrived, and nothing moves."""
    page.evaluate("document.fonts.ready")
    page.locator(".boot, [aria-busy]").first.wait_for(state="detached")
    page.wait_for_timeout(350)


def early_afternoon():
    """A time zone where it is between two and three: the demo's Mei is "back at 15:00"."""
    ahead = (14 - time.gmtime().tm_hour + 11) % 24 - 11
    return f"Etc/GMT{-ahead:+d}" if ahead else "Etc/GMT"  # the signs in these names are reversed


def rounded(image, radius, scheme):
    """Round corners and a thin line, so that a picture has an edge on any page."""
    r, w, h = round(radius * SCALE), *image.size
    big = Image.new("L", (w * 4, h * 4))
    ImageDraw.Draw(big).rounded_rectangle((0, 0, w * 4 - 1, h * 4 - 1), r * 4, fill=255)
    mask = big.resize(image.size, Image.LANCZOS)
    inner = Image.new("L", (w * 4, h * 4))
    ImageDraw.Draw(inner).rounded_rectangle((6, 6, w * 4 - 7, h * 4 - 7), r * 4 - 6, fill=255)
    line = ImageChops.subtract(mask, inner.resize(image.size, Image.LANCZOS))
    out = image.convert("RGB")
    out.paste(Image.new("RGB", image.size, LINE[scheme]), mask=line)
    out.putalpha(mask)
    return out


def save_png(path, image, scheme):
    """A palette of 256 colours is plenty for a UI, and a quarter of the size."""
    alpha = image.getchannel("A")
    flat = image.convert("RGB").quantize(240, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    # The corners take the last entries of the palette: one colour in a few strengths.
    palette = flat.getpalette()[: 240 * 3]
    palette += [0] * (240 * 3 - len(palette)) + list(ImageColor.getrgb(LINE[scheme])) * 16
    out = flat.copy()
    out.putpalette(palette)
    pixels, a = out.load(), alpha.load()
    if alpha.getextrema()[0] < 255:
        for y in range(image.height):
            row = alpha.crop((0, y, image.width, y + 1))
            if row.getextrema()[0] == 255:
                continue
            for x in range(image.width):
                if a[x, y] < 255:
                    pixels[x, y] = 240 + a[x, y] // 16
    out.save(path, optimize=True, transparency=bytes([255] * 240 + [min(255, i * 17) for i in range(16)]))
    report(path, image.size)


def save_gif(path, pictures, durations):
    """One palette for all frames, so that only what changed is stored."""
    width, height = pictures[0].size
    film = Image.new("RGB", (width, height * len(pictures)))
    for i, p in enumerate(pictures):
        film.paste(p, (0, i * height))
    film = film.quantize(255, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    frames = [film.crop((0, i * height, width, (i + 1) * height)) for i in range(len(pictures))]
    frames[0].save(path, save_all=True, append_images=frames[1:], duration=durations, loop=0, optimize=False, disposal=1)
    report(path, (width, height))


def report(path, size):
    print(f"  {path.name:<18} {size[0]}x{size[1]}  {path.stat().st_size // 1024} KB")


# ---- the board and its Slack ----


class MadeUpSlack(http.server.BaseHTTPRequestHandler):
    """Just enough of Slack for the setup page to show a channel that works."""

    ANSWERS = {
        "auth.test": {"user": "agentboard", "team": "Acme", "user_id": "UBOT", "bot_id": "B1"},
        "users.conversations": {"channels": [{"id": "C1", "name": "website"}, {"id": "C2", "name": "ops"}]},
        "conversations.history": {"messages": []},
        "conversations.replies": {"messages": []},
    }
    posted = 0

    def do_GET(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        method = self.path.split("?")[0].strip("/")
        MadeUpSlack.posted += 1
        ts = f"{int(time.time())}.{MadeUpSlack.posted:06d}"
        body = json.dumps({"ok": True, "ts": ts, "channel": "C1", **self.ANSWERS.get(method, {})}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_GET

    def log_message(self, *_):
        pass


def clean_env(**more):
    """Without what a coding agent or a hub of yours would add."""
    ours = {k: v for k, v in os.environ.items() if not k.startswith(("AGENTBOARD", "CLAUDE", "CODEX", "OPENCODE", "ANTIGRAVITY"))}
    return {**ours, **{k: str(v) for k, v in more.items()}}


def starts(command, log, env, says):
    """Start a program and wait until it says something; returns it and what matched."""
    with open(log, "wb") as out:
        p = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT)
    for _ in range(100):
        text = Path(log).read_text(errors="replace")
        if m := re.search(says, text, re.S):
            return p, m
        if p.poll() is not None:
            break
        time.sleep(0.1)
    p.terminate()
    raise SystemExit(f"{' '.join(map(str, command))} did not start:\n{text}")


def free_port():
    with http.server.HTTPServer(("127.0.0.1", 0), MadeUpSlack) as s:
        return s.server_port


def build():
    print("Building…")
    subprocess.run(["cargo", "build"], cwd=ROOT, check=True)
    meta = subprocess.run(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT, check=True, capture_output=True)
    return Path(json.loads(meta.stdout)["target_directory"]) / "debug" / "agentboard"


def main():
    a = argparse.ArgumentParser(description="Take the pictures in docs/images again.")
    a.add_argument("--agentboard", type=Path, help="the program to use (default: build it with cargo)")
    a.add_argument("--browser", help="path to a Chromium or Chrome (default: the one Playwright installed)")
    a.add_argument("--out", type=Path, default=ROOT / "docs" / "images")
    a.add_argument("--only", nargs="+", metavar="NAME", help="just these, e.g. talk rules question")
    o = a.parse_args()
    program = (o.agentboard or build()).resolve()
    o.out.mkdir(parents=True, exist_ok=True)

    slack = http.server.ThreadingHTTPServer(("127.0.0.1", 0), MadeUpSlack)
    threading.Thread(target=slack.serve_forever, daemon=True).start()
    running = []
    with tempfile.TemporaryDirectory(prefix="agentboard-pictures-") as logs:
        env = clean_env(AGENTBOARD_SLACK_API=f"http://127.0.0.1:{slack.server_port}", AGENTBOARD_UI_DIR=ROOT / "ui")
        try:
            demo, m = starts(
                [program, "demo", "--port", str(free_port()), "--no-open"],
                f"{logs}/demo.log", env, r"team, in (.+?)\. Ctrl.*?login\?k=(\S+).*? is up at ",
            )  # fmt: skip
            running.append(demo)
            home, code = m.groups()
            # The same board as a hub: that is what a team has, and its invites carry a real address.
            port = free_port()
            hub, _ = starts(
                [program, "up", "--port", str(port), "--url", "https://agentboard.example.com", "--name", "Acme"],
                f"{logs}/hub.log", {**env, "AGENTBOARD_HOME": home}, r" is up at ",
            )  # fmt: skip
            running.append(hub)
            base = f"http://127.0.0.1:{port}"
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=o.browser)
                first = browser.new_context()
                page = first.new_page()
                page.goto(f"{base}/login?k={code}")
                page.locator(".ticket").first.wait_for()
                s = Studio(browser, base, first.storage_state(), home, program, o.out, o.only)
                stills(s)
                if s.wants("question"):
                    s.answer("Refund orders from before 2024 too?", "Leave them out")
                    animation(s)
                browser.close()
        finally:
            for p in reversed(running):
                p.terminate()
                p.wait(10)
            slack.shutdown()


if __name__ == "__main__":
    main()
