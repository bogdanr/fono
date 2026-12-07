#!/usr/bin/env python3
"""Write Markdown copies of the site's pages and llms-full.txt.

AI assistants and agents read plain text more reliably than HTML. For every
page listed in PAGES this writes `<page>.md` next to it (the llms.txt
convention: `/index.html` -> `/index.html.md`) and then joins them into
`/llms-full.txt`. Only the page's <main> is converted; scripts, canvases,
the decorative demo and form controls are dropped.

Run it after changing page content:  python3 tools/build-llms.py
"""
import re
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = "https://fono.page"

# (file, URL path, include in llms-full.txt)
PAGES = [
    ("index.html", "/", True),
    ("linux-voice-dictation/index.html", "/linux-voice-dictation/", True),
    ("home-assistant/index.html", "/home-assistant/", True),
    ("voice-coding-agents/index.html", "/voice-coding-agents/", True),
    ("offline-voice-assistant/index.html", "/offline-voice-assistant/", True),
    ("compare/index.html", "/compare/", True),
    ("how-it-thinks.html", "/how-it-thinks.html", True),
    ("calibration/index.html", "/calibration/", False),
]

SKIP_TAGS = {"script", "style", "canvas", "svg", "button", "select", "input", "textarea", "noscript", "template", "iframe"}
SKIP_CLASSES = {"desk", "stage-tabs", "skip-link", "crumbs", "gallery", "browser", "term-card", "hc-fig", "news-ver"}
BLOCK = {"p", "div", "section", "article", "header", "footer", "figure", "figcaption", "dl", "dt", "dd", "details", "summary", "main", "nav", "aside"}
VOID = {"br", "img", "hr", "meta", "link", "input", "source", "wbr"}


class ToMarkdown(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.out = []
        self.skip = 0           # depth inside a skipped element
        self.stack = []         # open tags, to match skips
        self.lists = []         # 'ul' / 'ol' with counters
        self.link = None
        self.pre = False
        self.table = None       # list of rows, each a list of cells
        self.cell = None
        self.in_li = False

    # ---- helpers
    def emit(self, text):
        if self.cell is not None:
            self.cell.append(text)
        else:
            self.out.append(text)

    def block(self):
        if self.cell is not None:
            return
        # Inside a list item, blocks run on in the same line.
        self.out.append(" " if self.lists and self.in_li else "\n\n")

    # ---- parser callbacks
    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag in VOID:
            if tag == "br" and not self.skip:
                self.emit("  \n")
            return
        if self.skip:
            self.stack.append((tag, False, ""))
            return
        cls = set((a.get("class") or "").split())
        if tag in SKIP_TAGS or cls & SKIP_CLASSES or a.get("aria-hidden") == "true" or "hidden" in a or a.get("role") == "img":
            # A drawn mock-up says what it shows in its label; keep that.
            if a.get("role") == "img" and a.get("aria-label"):
                self.block()
                self.emit("*" + a["aria-label"] + "*")
                self.block()
            self.stack.append((tag, True, ""))
            self.skip += 1
            return
        self.stack.append((tag, False, a.get("class") or ""))
        if tag in ("h1", "h2", "h3", "h4") and self.in_li:
            self.emit("**")
        elif tag in ("h1", "h2", "h3", "h4"):
            self.block()
            self.emit("#" * int(tag[1]) + " ")
        elif tag == "summary":
            self.block()
            self.emit("### ")
        elif tag in BLOCK:
            self.block()
        elif tag in ("ul", "ol"):
            self.block()
            self.lists.append([tag, 0])
        elif tag == "li":
            kind = self.lists[-1] if self.lists else ["ul", 0]
            kind[1] += 1
            self.in_li = True
            self.emit("\n" + ("  " * (len(self.lists) - 1)) + ("- " if kind[0] == "ul" else f"{kind[1]}. "))
        elif tag in ("strong", "b"):
            self.emit("**")
        elif tag in ("em", "i"):
            self.emit("*")
        elif tag in ("code", "kbd") and not self.pre:
            self.emit("`")
        elif tag == "pre":
            self.block()
            self.pre = True
            self.emit("```\n")
        elif tag == "a":
            href = a.get("href", "")
            if href.startswith("/"):
                href = SITE + href
            elif href.startswith("#"):
                href = ""
            self.link = href
            if href:
                self.emit("[")
        elif tag == "table":
            self.block()
            self.table = []
        elif tag == "tr" and self.table is not None:
            self.table.append([])
        elif tag in ("td", "th") and self.table is not None:
            self.cell = []

    def handle_endtag(self, tag):
        if tag in VOID:
            return
        # pop to the matching open tag
        cls = ""
        while self.stack:
            t, started_skip, cls = self.stack.pop()
            if started_skip:
                self.skip -= 1
            if t == tag:
                break
        if self.skip:
            return
        if tag == "span" and "h4" in cls.split():
            # a card title followed by its description, inside one link
            self.emit(": ")
            return
        if tag in ("h1", "h2", "h3", "h4") and self.in_li:
            self.emit("** —")
        elif tag == "li":
            self.in_li = False
        elif tag in ("h1", "h2", "h3", "h4", "summary") or tag in BLOCK:
            self.block()
        elif tag in ("ul", "ol"):
            if self.lists:
                self.lists.pop()
            self.block()
        elif tag in ("strong", "b"):
            self.emit("**")
        elif tag in ("em", "i"):
            self.emit("*")
        elif tag in ("code", "kbd") and not self.pre:
            self.emit("`")
        elif tag == "pre":
            self.pre = False
            self.emit("\n```")
            self.block()
        elif tag == "a":
            if self.link:
                self.emit(f"]({self.link})")
            self.link = None
        elif tag in ("td", "th") and self.table is not None and self.cell is not None:
            text = re.sub(r"\s+", " ", "".join(self.cell)).strip().replace("|", "\\|")
            self.table[-1].append(text)
            self.cell = None
        elif tag == "table" and self.table is not None:
            rows = [r for r in self.table if r]
            self.table = None
            if rows:
                width = max(len(r) for r in rows)
                rows = [r + [""] * (width - len(r)) for r in rows]
                lines = ["| " + " | ".join(rows[0]) + " |", "|" + "---|" * width]
                lines += ["| " + " | ".join(r) + " |" for r in rows[1:]]
                self.out.append("\n".join(lines))
            self.block()

    def handle_data(self, data):
        if self.skip:
            return
        if self.pre:
            self.emit(data)
        else:
            self.emit(re.sub(r"\s+", " ", data))

    def markdown(self):
        text = "".join(self.out)
        text = re.sub(r"[ \t]+\n", "\n", text)
        text = re.sub(r"\n[ \t]+(?=[^\s-])", "\n", text)
        text = re.sub(r"\n{3,}", "\n\n", text)
        text = re.sub(r"\[\s*\]\([^)]*\)", "", text)
        text = re.sub(r"\[\s+", "[", text)
        text = re.sub(r"\s+\]\(", "](", text)
        text = re.sub(r"\*\*[ \t]+", "** ", text)
        text = re.sub(r"(\n- )\s+", r"\1", text)
        text = re.sub(r" {2,}(?=\S)", " ", text)
        return text.strip() + "\n"


def page_markdown(path, url):
    html = (ROOT / path).read_text()
    title = re.search(r"<title>(.*?)</title>", html, re.S).group(1).strip()
    desc = re.search(r'<meta name="description" content="([^"]*)"', html)
    m = re.search(r"<main[^>]*>(.*)</main>", html, re.S)
    body = m.group(1) if m else html
    p = ToMarkdown()
    p.feed(body)
    head = f"<!-- {SITE}{url} -->\n\n"
    if desc:
        head += f"> {desc.group(1)}\n\n"
    return head + p.markdown(), title


def main():
    full = [
        "# Fono\n\n> Fono is a free, open-source (GPL-3.0) voice app for Linux, macOS and Windows: dictation into any app, "
        "a spoken assistant, voice for coding agents, and a voice server for Home Assistant. It runs on your computer; "
        "cloud providers are optional. This file is every page of https://fono.page as Markdown.\n"
    ]
    for path, url, in_full in PAGES:
        if not (ROOT / path).exists():
            print("skip (missing)", path)
            continue
        md, title = page_markdown(path, url)
        out = ROOT / (path + ".md")
        out.write_text(md)
        print(f"{out.relative_to(ROOT)}  {len(md)} bytes")
        if in_full:
            full.append(f"\n\n---\n\n{md}")
    (ROOT / "llms-full.txt").write_text("".join(full))
    print("llms-full.txt", sum(len(x) for x in full), "bytes")


if __name__ == "__main__":
    main()
