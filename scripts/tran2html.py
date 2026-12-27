#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["markdown-it-py>=3.0"]
# ///
"""Convert docs/guide.md and docs/guide.zh-CN.md into one bilingual index.html.

Usage:
    scripts/tran2html.py -t [-o dist/index.html]

English comes from docs/guide.md and Simplified Chinese from docs/guide.zh-CN.md.
Both are embedded in a single page; English is shown by default and a switch in
the top bar (or `?lang=zh`) selects Chinese. The stylesheet, script, and logo in
scripts/tran2html.css, scripts/tran2html.js, and docs/assets/logo.svg are inlined,
so the file has no external assets and can be copied as-is into an nginx root
directory.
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
CSS_FILE = SCRIPTS / "tran2html.css"
JS_FILE = SCRIPTS / "tran2html.js"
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


# `contents` is both the navigation label and the heading of the in-page table of
# contents, which the navigation rail replaces and the HTML therefore drops.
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


def assign_heading_ids(tokens: list[Token], prefix: str) -> list[tuple[int, str, str]]:
    """Set a language-prefixed `id` on every heading; return (level, id, title)."""
    seen: dict[str, int] = {}
    headings: list[tuple[int, str, str]] = []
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


def split_document(tokens: list[Token], skip: str) -> tuple[list[Token], list[Token]]:
    """Split tokens into the preamble before the first h2 and the body.

    The body drops the h2 section titled `skip`, whose table of contents the
    navigation rail replaces.
    """
    starts = [
        i
        for i, tok in enumerate(tokens)
        if tok.type == "heading_open" and tok.tag == "h2"
    ]
    if not starts:
        return tokens, []
    preamble = tokens[: starts[0]]
    body: list[Token] = []
    for start, end in zip(starts, starts[1:] + [len(tokens)]):
        if inline_text(tokens[start + 1]) != skip:
            body.extend(tokens[start:end])
    return preamble, body


def render_nav(headings: list[tuple[int, str, str]], label: str) -> str:
    """Render headings as nested lists: chapters, their sections, their subsections."""
    out = [f'<nav class="toc" aria-label="{escape(label)}">', "<ol>"]
    depth = 1
    first = True
    for level, slug, title in headings:
        if not 2 <= level <= 4:
            continue
        target = min(level - 1, depth + 1)
        if first:
            first = False
        elif target > depth:
            out.append("<ol>")
            depth += 1
        else:
            out.append("</li>")
            while depth > target:
                out.append("</ol></li>")
                depth -= 1
        out.append(f'<li><a href="#{escape(slug)}">{escape(title)}</a>')
    while depth > 0:
        out.append("</li></ol>")
        depth -= 1
    out.append("</nav>")
    return "\n".join(out)


def render_doc(lang: Lang, logo: str, version: str) -> tuple[str, list[int]]:
    ui = lang.ui
    md = MarkdownIt("commonmark").enable(["table", "strikethrough"])
    # Wide reference tables scroll inside their own box instead of stretching the page.
    md.renderer.rules["table_open"] = lambda tokens, idx, options, env: (
        '<div class="table-wrap"><table>'
    )
    md.renderer.rules["table_close"] = lambda tokens, idx, options, env: (
        "</table></div>"
    )
    tokens = md.parse(lang.source.read_text(encoding="utf-8"))
    headings = assign_heading_ids(tokens, lang.code)
    rewrite_tokens(tokens, lang.code, lang.source)
    preamble, body = split_document(tokens, ui["contents"])
    # The dropped table of contents must not leave a dead link in the rail.
    body_ids = {tok.attrGet("id") for tok in body if tok.type == "heading_open"}
    nav = [heading for heading in headings if heading[1] in body_ids]
    nav_levels = [level for level, _, _ in nav if 2 <= level <= 4]
    hero = md.renderer.render(preamble, md.options, {})
    content = md.renderer.render(body, md.options, {})
    rendered = f"""<div class="doc" data-doc="{lang.code}" lang="{lang.html_lang}" data-title="{escape(ui["title"])}" data-copy="{escape(ui["copy"])}" data-copied="{escape(ui["copied"])}" data-permalink="{escape(ui["permalink"])}" data-top="{escape(ui["top"])}">
<a class="skip-link" href="#{lang.code}-content">{escape(ui["skip"])}</a>
<aside class="rail" id="{lang.code}-rail">
<a class="brand" href="#{lang.code}-top"><img class="brand-mark" src="{logo}" alt="" width="40" height="40"><span><span class="brand-head"><span class="brand-name">pp</span><span class="brand-version">{escape(version)}</span></span><span class="brand-tag">{escape(ui["tagline"])}</span></span></a>
<div class="filter">
<svg class="icon" aria-hidden="true"><use href="#i-search"/></svg>
<input type="search" placeholder="{escape(ui["filter"])}" aria-label="{escape(ui["filter"])}" autocomplete="off" spellcheck="false">
<button class="filter-clear" type="button" aria-label="{escape(ui["clear"])}" hidden><svg class="icon" aria-hidden="true"><use href="#i-x"/></svg></button>
</div>
{render_nav(nav, ui["contents"])}
<p class="toc-empty" hidden>{escape(ui["filter_empty"])}</p>
</aside>
<div class="sheet">
<header class="masthead">
<button class="menu" type="button" aria-controls="{lang.code}-rail" aria-expanded="false" aria-label="{escape(ui["menu"])}"><svg class="icon" aria-hidden="true"><use href="#i-menu"/></svg></button>
<p class="running" aria-hidden="true"><span class="running-chapter"></span><span class="running-section"></span></p>
<div class="lang-switch" role="group" aria-label="{escape(ui["language"])}">
<a href="#" data-lang="en" lang="en">English</a><a href="#" data-lang="zh" lang="zh-CN">中文</a>
</div>
<div class="flight" aria-hidden="true"><i></i><img src="{logo}" alt=""></div>
</header>
<main id="{lang.code}-content" tabindex="-1">
<header class="hero" id="{lang.code}-top">
<img class="hero-mark" src="{logo}" alt="" width="88" height="88">
<div class="hero-text">
{hero}
</div>
</header>
{content}
</main>
<footer class="colophon"><p>pp {escape(version)} · {escape(ui["colophon"])} <a href="{REPO_URL}" target="_blank" rel="noopener noreferrer">{escape(ui["home"])}</a></p></footer>
</div>
</div>
"""
    return rendered, nav_levels


def convert() -> str:
    css = CSS_FILE.read_text(encoding="utf-8")
    js = JS_FILE.read_text(encoding="utf-8")
    logo = svg_data_uri(LOGO_FILE)
    version = read_version()
    rendered = [render_doc(lang, logo, version) for lang in LANGS]
    levels = [doc_levels for _, doc_levels in rendered]
    if len(levels) > 1 and any(item != levels[0] for item in levels[1:]):
        print(
            "warning: heading structure differs between guides; language switching may land on a mismatched section",
            file=sys.stderr,
        )
    docs = "".join(doc_html for doc_html, _ in rendered)
    return f"""<!DOCTYPE html>
<html lang="en" data-lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>pp · User Guide</title>
<meta name="description" content="User guide for pp, a Pi-style terminal coding agent written in Rust.">
<link rel="icon" href="{logo}">
<style>
{css}</style>
<script>
{js}</script>
</head>
<body>
{ICONS}
<div class="scrim"></div>
{docs}<button class="to-top" type="button" hidden><svg class="icon" aria-hidden="true"><use href="#i-up"/></svg></button>
</body>
</html>
"""


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Convert docs/guide.md and docs/guide.zh-CN.md into one bilingual index.html."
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
        help="output file (default: dist/index.html)",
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
    html = convert()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(html, encoding="utf-8")
    print(f"tran2html: wrote {args.output} ({args.output.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
