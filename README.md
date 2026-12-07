# Fono — site

The source for [fono.page](https://fono.page), the website of
[Fono](https://github.com/bogdanr/fono). A static site with no build step;
this branch is served as-is by GitHub Pages. The project code lives on `main`.

## Layout

```
index.html               home page
assets/home.css, home.js home page styles and behaviour (desktop demo, overlay gallery)
how-it-thinks.html       explainer of how a language model works, with the Cortex overlay
how-it-thinks/           its scripts, styles and model traces
calibration/             speech model benchmarks behind the setup wizard's choice
setup-demo/              the settings page from the binary, running on sample data
shared/site.css          design system: tokens, type, nav, footer, buttons
shared/site.js           theme toggle, copy buttons, GitHub star count
shared/fono-overlay.js   browser port of the app's recording overlay (all styles)
shared/_chrome.html      reference head/nav/footer markup to copy into new pages
assets/fonts/            Fono Sans and Fono Mono (renamed subsets of Mona Sans and Monaspace Neon, OFL-1.1)
linux-voice-dictation/, home-assistant/, voice-coding-agents/,
offline-voice-assistant/, compare/   topic pages, one problem each
tools/                   page sources and the scripts that build pages and llms-full.txt
llms.txt, llms-full.txt, *.md        plain-text copies for AI assistants
install                  POSIX sh installer served at https://fono.page/install
```

Topic pages (`linux-voice-dictation/`, `home-assistant/`, `voice-coding-agents/`,
`offline-voice-assistant/`, `compare/`) are written as a body and a metadata
file in `tools/pages/<page>/` and wrapped with the home page's head, nav and
footer by `tools/compose-page.py`. Re-run it for every topic page after the
home page's nav or footer changes:

```sh
for d in linux-voice-dictation home-assistant voice-coding-agents offline-voice-assistant compare; do
  python3 tools/compose-page.py tools/pages/$d/body.html tools/pages/$d/page.json $d/index.html
done
```

The other pages share no templates: when the nav or footer changes, update
them from `shared/_chrome.html`.

## For search engines and AI assistants

- `llms.txt` describes Fono and lists every page.
- Every page has a Markdown copy at its address plus `.md`, and `llms-full.txt`
  joins them. Regenerate both after changing any page's content:
  `python3 tools/build-llms.py`.
- Structured data (JSON-LD) lives in each page's head; topic pages get theirs
  from `tools/pages/<page>/page.json`, including the FAQ, which must match the
  visible questions word for word.
- `sitemap.xml` lists every page; update `lastmod` when a page changes.

The `install` script is what `curl -fsSL https://fono.page/install | sh` runs.
It resolves the latest release from `bogdanr/fono`, downloads the matching
binary and starts setup.

## Fonts

Fono Sans and Fono Mono are subsets of Mona Sans and Monaspace Neon, renamed
because both carry a Reserved Font Name under the SIL Open Font License.
Licences: `assets/fonts/OFL-FonoSans.txt`, `assets/fonts/OFL-FonoMono.txt`.

## Local preview

```sh
python3 -m http.server 8000
```

Then open http://localhost:8000. Paths are root-absolute, so serve the
worktree root.

## Deploy

GitHub Pages serves this branch at the repo root (Settings → Pages → Deploy
from a branch → `site` / root). `CNAME` points at `fono.page`.
