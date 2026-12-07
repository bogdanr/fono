#!/usr/bin/env python3
"""Wrap a page body in the site's head, nav and footer.

The site has no build step; this script is run by hand when a topic page is
added or its body changes. The nav and footer are copied from index.html, so
they match the home page exactly.

usage: tools/compose-page.py BODY.html META.json OUT.html

META.json keys:
  title, description, path (e.g. "/linux-voice-dictation/"),
  og_title (optional), jsonld (list of objects), css (extra stylesheets),
  breadcrumb (name of this page; adds a BreadcrumbList)
"""
import html
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = "https://fono.page"


def chrome():
    s = (ROOT / "index.html").read_text()
    nav = s[s.index('<a class="skip-link"'):s.index("</header>") + len("</header>")]
    footer = s[s.index('<footer class="site-footer">'):s.index("</footer>") + len("</footer>")]
    # In-page anchors on the home page point back to it from other pages.
    nav = nav.replace('href="#', 'href="/#')
    footer = footer.replace('href="#', 'href="/#')
    return nav, footer


def main():
    body_path, meta_path, out_path = sys.argv[1:4]
    meta = json.loads(Path(meta_path).read_text())
    body = Path(body_path).read_text()
    nav, footer = chrome()
    url = SITE + meta["path"]
    title = meta["title"]
    desc = meta["description"]
    e = lambda v: html.escape(v, quote=True)
    ld = list(meta.get("jsonld", []))
    if meta.get("breadcrumb"):
        ld.append({
            "@context": "https://schema.org",
            "@type": "BreadcrumbList",
            "itemListElement": [
                {"@type": "ListItem", "position": 1, "name": "Fono", "item": SITE + "/"},
                {"@type": "ListItem", "position": 2, "name": meta["breadcrumb"], "item": url},
            ],
        })
    css = "".join(f'<link rel="stylesheet" href="{c}" />\n' for c in meta.get("css", []))
    ld_html = "".join(
        '<script type="application/ld+json">\n' + json.dumps(x, indent=2, ensure_ascii=False) + "\n</script>\n"
        for x in ld
    )
    md = meta["path"] + ("index.html.md" if meta["path"].endswith("/") else ".md")
    head = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<script>(function(){{var t;try{{t=localStorage.getItem('fono-theme');}}catch(e){{}}if(t!=='light'&&t!=='dark'){{t=matchMedia('(prefers-color-scheme: light)').matches?'light':'dark';}}document.documentElement.dataset.theme=t;}})();</script>
<title>{e(title)}</title>
<meta name="description" content="{e(desc)}" />
<meta name="robots" content="index,follow,max-image-preview:large,max-snippet:-1" />
<meta name="theme-color" content="#0b0b0d" />
<link rel="canonical" href="{url}" />
<link rel="alternate" type="text/markdown" href="{md}" title="This page as Markdown" />
<link rel="icon" href="/favicon.svg" type="image/svg+xml" />
<link rel="apple-touch-icon" href="/apple-touch-icon.png" sizes="180x180" />
<link rel="manifest" href="/site.webmanifest" />
<meta property="og:title" content="{e(meta.get('og_title', title))}" />
<meta property="og:description" content="{e(desc)}" />
<meta property="og:url" content="{url}" />
<meta property="og:type" content="website" />
<meta property="og:site_name" content="Fono" />
<meta property="og:image" content="{SITE}/assets/og.png" />
<meta property="og:image:width" content="1200" />
<meta property="og:image:height" content="630" />
<meta name="twitter:card" content="summary_large_image" />
<meta name="twitter:title" content="{e(meta.get('og_title', title))}" />
<meta name="twitter:description" content="{e(desc)}" />
<meta name="twitter:image" content="{SITE}/assets/og.png" />
<link rel="preload" href="/assets/fonts/fono-sans-latin.woff2" as="font" type="font/woff2" crossorigin />
<link rel="stylesheet" href="/shared/site.css" />
{css}<script src="/shared/site.js" defer></script>
{ld_html}</head>
<body>
"""
    out = head + nav + "\n\n" + body.strip() + "\n\n" + footer + "\n</body>\n</html>\n"
    Path(out_path).parent.mkdir(parents=True, exist_ok=True)
    Path(out_path).write_text(out)
    # Sanity: one h1, valid JSON-LD.
    assert len(re.findall(r"<h1", out)) == 1, "a page needs exactly one h1"
    print(out_path, len(out), "bytes")


if __name__ == "__main__":
    main()
