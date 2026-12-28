#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["markdown-it-py>=3.0"]
# ///
"""Build a bilingual guide index and one HTML file per chapter.

Usage:
    scripts/tran2html.py -t [-o dist/index.html]

Each page embeds both languages and the logo. All pages share guide.css
and guide.js in the output directory. Keep these files together. A custom
entry name such as book.html prefixes the chapters (book-getting-started.html).
"""

from __future__ import annotations

import argparse
import base64
import mimetypes
import re
import sys
import tomllib
from dataclasses import dataclass
from html import escape
from pathlib import Path
from urllib.parse import quote, unquote

from markdown_it import MarkdownIt
from markdown_it.token import Token

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
CARGO_TOML = ROOT / "Cargo.toml"
DEFAULT_OUTPUT = ROOT / "dist" / "index.html"
CSS_FILE = SCRIPTS / "guide.css"
JS_FILE = SCRIPTS / "guide.js"
LOGO_FILE = ROOT / "docs" / "assets" / "logo.svg"
# Project home for guide links to repo files (e.g. README, subagents.md, scripts)
# that do not exist under the nginx root.
REPO_URL = "https://github.com/vashstorm/pp"
REPO_BLOB_BASE = f"{REPO_URL}/blob/main"
GUIDE_LINKS = ("guide.md", "guide.zh-CN.md", "docs/guide.md", "docs/guide.zh-CN.md")


@dataclass(frozen=True)
class Lang:
    """One guide source plus the page chrome copy shown with it."""

    code: str
    html_lang: str
    source: Path
    ui: dict[str, str]


# The generated directory replaces the Markdown section named by `contents`.
LANGS = (
    Lang(
        "en",
        "en",
        ROOT / "docs" / "guide.md",
        {
            "contents": "Contents",
            "title": "pp · User Guide",
            "tagline": "paper plane · Your coding agent in the terminal",
            "filter": "Filter sections",
            "clear": "Clear filter",
            "filter_empty": "No matching sections",
            "copy": "Copy code",
            "copied": "Copied",
            "permalink": "Permalink to this section",
            "top": "Back to top",
            "menu": "Open contents",
            "skip": "Skip to content",
            "language": "Language",
            "colophon": "Built from docs/guide.md and docs/guide.zh-CN.md by scripts/tran2html.py.",
            "home": "Project home",
        },
    ),
    Lang(
        "zh",
        "zh-CN",
        ROOT / "docs" / "guide.zh-CN.md",
        {
            "contents": "目录",
            "title": "pp · 使用指南",
            "tagline": "纸飞机 · 终端里的编程助手",
            "filter": "筛选章节",
            "clear": "清除筛选",
            "filter_empty": "没有匹配的章节",
            "copy": "复制代码",
            "copied": "已复制",
            "permalink": "本节固定链接",
            "top": "回到顶部",
            "menu": "打开目录",
            "skip": "跳到正文",
            "language": "语言",
            "colophon": "由 scripts/tran2html.py 根据 docs/guide.md 与 docs/guide.zh-CN.md 生成。",
            "home": "项目首页",
        },
    ),
)

EXTERNAL_PREFIXES = ("http://", "https://", "mailto:", "data:")
HTML_HREF = re.compile(r'href="([^"]*)"')
HTML_SRC = re.compile(r'src="([^"]*)"')
HTML_LANG_LINK = re.compile(
    r'<a href="(?:docs/)?guide(?:\.zh-CN)?\.md(?:#[^"]*)?">(.*?)</a>', re.DOTALL
)
HTML_REL_LINK = re.compile(
    r'<a href="((?!#|https?:|mailto:|data:)[^"]*)">(.*?)</a>', re.DOTALL
)

# Stroke icons drawn on a 24px grid; the page references them with <use href="#i-name">.
ICONS = """<svg class="sprite" xmlns="http://www.w3.org/2000/svg" aria-hidden="true" focusable="false">
<symbol id="i-search" viewBox="0 0 24 24"><circle cx="11" cy="11" r="6.5"/><path d="M16 16l4.5 4.5"/></symbol>
<symbol id="i-x" viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18"/></symbol>
<symbol id="i-menu" viewBox="0 0 24 24"><path d="M4 7h16M4 12h16M4 17h16"/></symbol>
<symbol id="i-copy" viewBox="0 0 24 24"><rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/></symbol>
<symbol id="i-check" viewBox="0 0 24 24"><path d="M5 12.5l4.5 4.5L19 7.5"/></symbol>
<symbol id="i-link" viewBox="0 0 24 24"><path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1"/><path d="M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/></symbol>
<symbol id="i-up" viewBox="0 0 24 24"><path d="M12 19V5M6 11l6-6 6 6"/></symbol>
<symbol id="i-arrow" viewBox="0 0 24 24"><path d="M4 12h16m-6-6 6 6-6 6"/></symbol>
<symbol id="i-book" viewBox="0 0 24 24"><path d="M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14"/></symbol>
<symbol id="i-getting-started" viewBox="0 0 24 24"><path d="m3 4 18 7-18 9 3-8-3-8Zm3 8 15-1"/></symbol>
<symbol id="i-configuration" viewBox="0 0 24 24"><path d="M3 7h4m5 0h9M3 17h9m5 0h4"/><circle cx="9.5" cy="7" r="2.5"/><circle cx="14.5" cy="17" r="2.5"/></symbol>
<symbol id="i-interactive-experience" viewBox="0 0 24 24"><rect x="2" y="4" width="20" height="16" rx="3"/><path d="m6 9 3 3-3 3m6 0h5"/></symbol>
<symbol id="i-tools-security" viewBox="0 0 24 24"><path d="m12 2 8 3v6q0 6-8 11-8-5-8-11V5l8-3Zm-4 10 3 3 5-6"/></symbol>
<symbol id="i-extensibility" viewBox="0 0 24 24"><path d="M4 7h5a3 3 0 1 1 5 0h4v4a3 3 0 1 1 0 5v5h-5a3 3 0 1 0-5 0H4Z"/></symbol>
<symbol id="i-sessions-context" viewBox="0 0 24 24"><path d="M3 11a9 9 0 1 1 2 7M3 5v6h6m3-4v5l3 2"/></symbol>
<symbol id="i-operations" viewBox="0 0 24 24"><path d="M2 12h5l3-9 4 18 3-9h5"/></symbol>
<symbol id="i-engineering" viewBox="0 0 24 24"><path d="m7 7-5 5 5 5m10-10 5 5-5 5M14 4l-4 16"/></symbol>
</svg>"""


def github_slug(text: str) -> str:
    """Approximate GitHub's heading anchor algorithm."""
    text = text.strip().lower()
    text = re.sub(r"[^\w\- ]", "", text)
    return text.replace(" ", "-")


def inline_text(token: Token) -> str:
    return "".join(
        c.content for c in token.children or [] if c.type in ("text", "code_inline")
    )


Heading = tuple[int, str, str]


def assign_heading_ids(tokens: list[Token], prefix: str) -> list[Heading]:
    """Set a language-prefixed `id` on every heading; return (level, id, title)."""
    seen: dict[str, int] = {}
    headings: list[Heading] = []
    for i, tok in enumerate(tokens):
        if tok.type != "heading_open":
            continue
        title = inline_text(tokens[i + 1])
        slug = github_slug(title) or "section"
        count = seen.get(slug, 0)
        seen[slug] = count + 1
        if count:
            slug = f"{slug}-{count}"
        tok.attrSet("id", f"{prefix}-{slug}")
        headings.append((int(tok.tag[1:]), f"{prefix}-{slug}", title))
    return headings


def data_uri(src: str, base: Path) -> str | None:
    """Inline a repo-relative asset as a data URI (None if it is not a local file)."""
    if src.startswith(EXTERNAL_PREFIXES) or src.startswith("#"):
        return None
    path = (base.parent / unquote(src)).resolve()
    if not path.is_file():
        return None
    mime = mimetypes.guess_type(path.name)[0] or "application/octet-stream"
    return f"data:{mime};base64,{base64.b64encode(path.read_bytes()).decode()}"


def svg_data_uri(path: Path) -> str:
    return f"data:image/svg+xml;base64,{base64.b64encode(path.read_bytes()).decode()}"


def read_version() -> str:
    """Read the workspace package version from Cargo.toml."""
    data = tomllib.loads(CARGO_TOML.read_text(encoding="utf-8"))
    version = data.get("workspace", {}).get("package", {}).get("version") or data.get(
        "package", {}
    ).get("version")
    if not isinstance(version, str) or not version.strip():
        raise ValueError(f"missing package version in {CARGO_TOML}")
    return f"v{version.strip()}"


def repo_file_url(href: str, base: Path) -> str | None:
    """Resolve an existing repo-relative file link to its GitHub URL."""
    path_part, _, fragment = href.partition("#")
    if not path_part:
        return None
    target = (base.parent / unquote(path_part)).resolve()
    if not target.is_relative_to(ROOT) or not target.is_file():
        return None
    rel = target.relative_to(ROOT).as_posix()
    url = REPO_URL if rel == "README.md" else f"{REPO_BLOB_BASE}/{quote(rel)}"
    return f"{url}#{fragment}" if fragment else url


def rewrite_html(html: str, prefix: str, base: Path) -> str:
    """Fix links and images inside raw HTML blocks of the guide."""
    html = HTML_LANG_LINK.sub(
        lambda m: (
            f'<a href="#" data-lang="{"zh" if "zh-CN" in m.group(0) else "en"}">{m.group(1)}</a>'
        ),
        html,
    )
    html = HTML_HREF.sub(
        lambda m: (
            f'href="#{prefix}-{unquote(m.group(1)[1:])}"'
            if m.group(1).startswith("#") and len(m.group(1)) > 1
            else m.group(0)
        ),
        html,
    )

    def resolve_rel_link(match: re.Match[str]) -> str:
        href, label = match.group(1), match.group(2)
        url = repo_file_url(href, base)
        if url:
            return (
                f'<a href="{escape(url)}" target="_blank" '
                f'rel="noopener noreferrer">{label}</a>'
            )
        return f'<span class="unlinked">{label}</span>'

    html = HTML_REL_LINK.sub(resolve_rel_link, html)
    return HTML_SRC.sub(
        lambda m: f'src="{data_uri(m.group(1), base) or m.group(1)}"',
        html,
    )


def rewrite_tokens(tokens: list[Token], prefix: str, base: Path) -> None:
    """Prefix in-page anchors, inline local images, and resolve links that leave the page.

    Links between the two guide files become language switches, and links to existing
    repository files (README, docs/subagents.md, scripts) resolve to GitHub URLs.
    Any remaining unresolvable relative links render as plain text instead of 404s.
    """
    for tok in tokens:
        if tok.type in ("html_block", "html_inline"):
            tok.content = rewrite_html(tok.content, prefix, base)
        dead = False
        for child in tok.children or []:
            if child.type in ("html_block", "html_inline"):
                child.content = rewrite_html(child.content, prefix, base)
            elif child.type == "image":
                uri = data_uri(child.attrGet("src") or "", base)
                if uri:
                    child.attrSet("src", uri)
            elif child.type == "link_open":
                href = child.attrGet("href") or ""
                if href.startswith("#"):
                    child.attrSet("href", f"#{prefix}-{unquote(href[1:])}")
                elif href.startswith(EXTERNAL_PREFIXES):
                    if not href.startswith(("mailto:", "data:")):
                        child.attrSet("target", "_blank")
                        child.attrSet("rel", "noopener noreferrer")
                elif href.split("#", 1)[0] in GUIDE_LINKS:
                    lang = "zh" if "zh-CN" in href else "en"
                    child.attrs = {"href": "#", "data-lang": lang}
                elif repo_url := repo_file_url(href, base):
                    child.attrs = {
                        "href": repo_url,
                        "target": "_blank",
                        "rel": "noopener noreferrer",
                    }
                else:
                    dead = True
                    child.type, child.tag = "span_open", "span"
                    child.attrs = {"class": "unlinked"}
            elif child.type == "link_close" and dead:
                child.type, child.tag = "span_close", "span"
                dead = False


@dataclass
class Page:
    tokens: list[Token]
    headings: list[Heading]
    name: str = ""
    icon_name: str = "book"

    @property
    def title(self) -> str:
        return self.headings[0][2]

    @property
    def slug(self) -> str:
        return self.headings[0][1]

    def document_title(self, lang: Lang) -> str:
        guide = lang.ui["title"]
        return f"{self.title} · {guide}" if self.headings[0][0] == 2 else guide

    def href(self, current: Page, slug: str = "") -> str:
        path = "" if self is current else quote(self.name)
        return escape(f"{path}#{slug or self.slug}")


def split_document(md: MarkdownIt, lang: Lang) -> list[Page]:
    """Assign stable IDs before splitting so old deep links still resolve."""
    tokens = md.parse(lang.source.read_text(encoding="utf-8"))
    headings = assign_heading_ids(tokens, lang.code)
    rewrite_tokens(tokens, lang.code, lang.source)
    starts = [
        i
        for i, tok in enumerate(tokens)
        if tok.type == "heading_open" and tok.tag == "h2" and tok.level == 0
    ]
    pages = []
    for start, end in zip([0, *starts], [*starts, len(tokens)]):
        if start and inline_text(tokens[start + 1]) == lang.ui["contents"]:
            continue
        part = tokens[start:end]
        ids = {tok.attrGet("id") for tok in part if tok.type == "heading_open"}
        if start:
            # Each chapter becomes a standalone document with one h1.
            for tok in part:
                if tok.type in ("heading_open", "heading_close"):
                    tok.tag = f"h{int(tok.tag[1:]) - 1}"
        pages.append(Page(part, [h for h in headings if h[1] in ids]))
    return pages


def icon(name: str) -> str:
    return f'<svg class="icon" aria-hidden="true"><use href="#i-{name}"/></svg>'


def render_nav(pages: list[Page], current: Page, label: str) -> str:
    """Keep all sections searchable, expanding only the current chapter."""
    out = [f'<nav class="toc" aria-label="{escape(label)}"><ol>']
    for page in pages:
        active = ' aria-current="page"' if page is current else ""
        out.append(
            f'<li><a href="{page.href(current)}"{active}>'
            f"{icon(page.icon_name)}{escape(label if page is pages[0] else page.title)}</a>"
        )
        if len(page.headings) > 1:
            out.append("<ol>")
            for level, slug, title in page.headings[1:]:
                if level <= 4:
                    out.append(
                        f'<li class="level-{level}"><a href="{page.href(current, slug)}">'
                        f"{escape(title)}</a></li>"
                    )
            out.append("</ol>")
        out.append("</li>")
    return "".join(out) + "</ol></nav>"


def directory(pages: list[Page], lang: Lang) -> str:
    out = [
        f'<h2 id="{lang.code}-{github_slug(lang.ui["contents"])}">{lang.ui["contents"]}</h2>',
        '<ol class="directory">',
    ]
    for page in pages[1:]:
        sections = "".join(
            f'<li><a href="{page.href(pages[0], slug)}">{escape(title)}</a></li>'
            for level, slug, title in page.headings
            if level == 3
        )
        out.append(
            f'<li><a class="chapter" href="{page.href(pages[0])}">'
            f"{escape(page.title)}{icon('arrow')}</a><ul>{sections}</ul></li>"
        )
    return "".join(out) + "</ol>"


def pager(pages: list[Page], index: int) -> str:
    current = pages[index]
    prev = pages[index - 1]
    links = f'<a rel="prev" href="{prev.href(current)}">{icon("arrow")}{escape(prev.title)}</a>'
    if index + 1 < len(pages):
        following = pages[index + 1]
        links += f'<a rel="next" href="{following.href(current)}">{escape(following.title)}{icon("arrow")}</a>'
    return f'<nav class="pager">{links}</nav>'


def render_doc(
    md: MarkdownIt,
    lang: Lang,
    pages: list[Page],
    index: int,
    logo: str,
    version: str,
) -> str:
    ui = lang.ui
    page = pages[index]
    title = page.document_title(lang)
    content = md.renderer.render(page.tokens, md.options, {})
    # Resolve the prefixed fragments from both Markdown and raw HTML.
    targets = {slug: target for target in pages for _, slug, _ in target.headings}
    targets[f"{lang.code}-{github_slug(ui['contents'])}"] = pages[0]

    def resolve(match: re.Match[str]) -> str:
        href = match.group(1)
        if href.startswith("#") and (target := targets.get(href[1:])):
            return f'href="{target.href(page, href[1:])}"'
        return match.group(0)

    content = HTML_HREF.sub(resolve, content)
    if index:
        content = f"<article>{content}</article>{pager(pages, index)}"
    else:
        content = f"""<header class="hero">
<div class="hero-text">{content}</div>
<svg class="route" viewBox="0 0 240 150" aria-hidden="true">
<path d="M5 129C60 104 108 149 120 108S56 75 84 112Q111 146 182 60" fill="none" stroke="currentColor" stroke-width="2" stroke-dasharray="5 5"/>
<circle cx="5" cy="129" r="4" fill="currentColor"/>
<image href="{logo}" x="145" y="6" width="88" height="88" transform="rotate(-15 189 50)"/>
</svg>
</header>{directory(pages, lang)}"""
    return f"""<div class="doc" data-doc="{lang.code}" lang="{lang.html_lang}" data-title="{escape(title)}" data-copy="{escape(ui["copy"])}" data-copied="{escape(ui["copied"])}" data-permalink="{escape(ui["permalink"])}" data-top="{escape(ui["top"])}">
<a class="skip-link" href="#{lang.code}-content">{escape(ui["skip"])}</a>
<aside class="rail" id="{lang.code}-rail">
<a class="brand" href="{pages[0].href(page)}"><img class="brand-mark" src="{logo}" alt="" width="40" height="40"><span><span class="brand-head"><span class="brand-name">pp</span><span class="brand-version">{escape(version)}</span></span><span class="brand-tag">{escape(ui["tagline"])}</span></span></a>
<div class="filter">
<svg class="icon" aria-hidden="true"><use href="#i-search"/></svg>
<input type="search" placeholder="{escape(ui["filter"])}" aria-label="{escape(ui["filter"])}" autocomplete="off" spellcheck="false">
<kbd>/</kbd>
<button class="filter-clear" type="button" aria-label="{escape(ui["clear"])}" hidden><svg class="icon" aria-hidden="true"><use href="#i-x"/></svg></button>
</div>
{render_nav(pages, page, ui["contents"])}
<p class="toc-empty" hidden>{escape(ui["filter_empty"])}</p>
</aside>
<div class="sheet" id="{lang.code}-top">
<header class="masthead">
<button class="menu" type="button" aria-controls="{lang.code}-rail" aria-expanded="false" aria-label="{escape(ui["menu"])}"><svg class="icon" aria-hidden="true"><use href="#i-menu"/></svg></button>
<p class="running"><a href="{pages[0].href(page)}">{escape(pages[0].title)}</a><span class="running-chapter">{escape(page.title) if index else ""}</span><span class="running-section"></span></p>
<div class="lang-switch" role="group" aria-label="{escape(ui["language"])}">
<a href="#" data-lang="en" lang="en">English</a><a href="#" data-lang="zh" lang="zh-CN">中文</a>
</div>
<div class="flight" aria-hidden="true"><i></i><img src="{logo}" alt=""></div>
</header>
<main id="{lang.code}-content" tabindex="-1">
{content}
</main>
<footer class="colophon"><p>pp {escape(version)} · {escape(ui["colophon"])} <a href="{REPO_URL}" target="_blank" rel="noopener noreferrer">{escape(ui["home"])}</a></p></footer>
</div>
</div>
"""


def convert(output: Path) -> dict[str, str]:
    files = {
        asset.name: asset.read_text(encoding="utf-8") for asset in (CSS_FILE, JS_FILE)
    }
    logo = svg_data_uri(LOGO_FILE)
    version = read_version()
    md = MarkdownIt("commonmark").enable(["table", "strikethrough"])
    md.renderer.rules["table_open"] = lambda tokens, idx, options, env: (
        '<div class="table-wrap"><table>'
    )
    md.renderer.rules["table_close"] = lambda tokens, idx, options, env: (
        "</table></div>"
    )
    guides = [split_document(md, lang) for lang in LANGS]
    if len(guides[0]) != len(guides[1]):
        raise ValueError("Both guides must have the same number of chapters")
    prefix = "" if output.stem == "index" else output.stem + "-"
    names = {name.casefold() for name in files}
    for index, pair in enumerate(zip(*guides)):
        english, chinese = pair
        if [h[0] for h in english.headings] != [h[0] for h in chinese.headings]:
            print(
                f"warning: heading structure differs in {english.title}",
                file=sys.stderr,
            )
        key = re.sub("-+", "-", english.slug.removeprefix("en-"))
        name = f"{prefix}{key}.html" if index else output.name
        if name.casefold() in names:
            raise ValueError(f"Duplicate output name: {name}")
        names.add(name.casefold())
        for page in pair:
            page.name = name
            if index:
                page.icon_name = key if f'id="i-{key}"' in ICONS else "book"

    for index, page in enumerate(guides[0]):
        docs = "".join(
            render_doc(md, lang, pages, index, logo, version)
            for lang, pages in zip(LANGS, guides)
        )
        title = page.document_title(LANGS[0])
        files[page.name] = f"""<!DOCTYPE html>
<html lang="en" data-lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(title)}</title>
<meta name="description" content="User guide for pp, a Pi-style terminal coding agent written in Rust.">
<link rel="icon" href="{logo}">
<link rel="stylesheet" href="{CSS_FILE.name}">
<script src="{JS_FILE.name}"></script>
</head>
<body>
{ICONS}
<div class="scrim"></div>
{docs}<button class="to-top" type="button" hidden>{icon("up")}</button>
</body>
</html>
"""
    return files


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Generate a bilingual guide index and one HTML page per chapter."
    )
    parser.add_argument(
        "-t",
        "--transform",
        action="store_true",
        help="run the markdown to HTML transformation",
    )
    parser.add_argument(
        "-o",
        "--output",
        type=Path,
        default=DEFAULT_OUTPUT,
        help="index file (default: dist/index.html), with chapters, CSS, and JS alongside it",
    )
    args = parser.parse_args()
    if not args.transform:
        parser.print_usage(sys.stderr)
        print("error: pass -t to run the transformation", file=sys.stderr)
        return 2
    for source in [lang.source for lang in LANGS] + [
        CARGO_TOML,
        CSS_FILE,
        JS_FILE,
        LOGO_FILE,
    ]:
        if not source.is_file():
            print(f"error: input not found: {source}", file=sys.stderr)
            return 1
    try:
        files = convert(args.output)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    args.output.parent.mkdir(parents=True, exist_ok=True)
    for name, content in files.items():
        path = args.output.with_name(name)
        path.write_text(content, encoding="utf-8")
        print(f"tran2html: wrote {path} ({path.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
