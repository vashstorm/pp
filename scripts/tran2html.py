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
the top-right corner (or `?lang=zh`) selects Chinese. The file has no external
assets and can be copied as-is into an nginx root directory.
"""

from __future__ import annotations

import argparse
import base64
import mimetypes
import re
import sys
from html import escape
from pathlib import Path
from urllib.parse import unquote

from markdown_it import MarkdownIt
from markdown_it.token import Token

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUTPUT = ROOT / "dist" / "index.html"
# (language code, html lang attribute, source file, nav label)
LANGS = [
    ("en", "en", ROOT / "docs" / "guide.md", "Contents"),
    ("zh", "zh-CN", ROOT / "docs" / "guide.zh-CN.md", "目录"),
]

CSS = """
:root { color-scheme: light dark; --bg:#fff; --fg:#1f2328; --muted:#59636e; --border:#d1d9e0;
  --code-bg:#f6f8fa; --accent:#0969da; --side:#f6f8fa; }
@media (prefers-color-scheme: dark) {
  :root { --bg:#0d1117; --fg:#e6edf3; --muted:#9198a1; --border:#3d444d;
    --code-bg:#161b22; --accent:#4493f8; --side:#010409; } }
* { box-sizing: border-box; }
html { scroll-behavior: smooth; scroll-padding-top: 1rem; }
body { margin:0; background:var(--bg); color:var(--fg);
  font:16px/1.7 -apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Noto Sans CJK SC",
  "Microsoft YaHei",Helvetica,Arial,sans-serif; }
html[data-lang="en"] .doc[data-doc="zh"], html[data-lang="zh"] .doc[data-doc="en"] { display:none; }
.lang-switch { position:fixed; top:.75rem; right:1rem; z-index:10; display:flex;
  border:1px solid var(--border); border-radius:6px; overflow:hidden; background:var(--bg);
  font-size:14px; line-height:1; }
.lang-switch a { padding:.45rem .8rem; color:var(--muted); text-decoration:none; }
html[data-lang="en"] .lang-switch a[data-lang="en"],
html[data-lang="zh"] .lang-switch a[data-lang="zh"] { background:var(--accent); color:#fff; }
.layout { display:flex; min-height:100vh; }
nav { width:280px; flex:none; position:sticky; top:0; height:100vh; overflow-y:auto;
  padding:1.5rem 1rem; background:var(--side); border-right:1px solid var(--border);
  font-size:14px; line-height:1.5; }
nav .nav-title { margin:0 0 .75rem; font-weight:700; }
nav ul { list-style:none; margin:0; padding:0; }
nav ul ul { padding-left:1rem; }
nav li { margin:.3rem 0; }
nav a { color:var(--muted); text-decoration:none; }
nav a:hover { color:var(--accent); }
nav .h2 > a { color:var(--fg); font-weight:600; }
main { flex:1; min-width:0; max-width:960px; margin:0 auto; padding:3rem 2.5rem 6rem; }
h1,h2,h3,h4,h5,h6 { line-height:1.3; margin:2rem 0 1rem; }
h1 { font-size:2rem; padding-bottom:.3em; border-bottom:1px solid var(--border); margin-top:0; }
h2 { font-size:1.5rem; padding-bottom:.3em; border-bottom:1px solid var(--border); }
h3 { font-size:1.25rem; }
h4 { font-size:1.05rem; }
a { color:var(--accent); }
p,ul,ol,table,pre,blockquote,details { margin:0 0 1rem; }
li { margin:.2rem 0; }
summary { cursor:pointer; }
code { font:.875em ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;
  background:var(--code-bg); padding:.15em .35em; border-radius:4px; }
pre { background:var(--code-bg); padding:1rem; border-radius:6px; overflow-x:auto;
  line-height:1.5; }
pre code { background:none; padding:0; font-size:.85rem; }
blockquote { padding:0 1rem; color:var(--muted); border-left:.25rem solid var(--border); }
table { display:block; overflow-x:auto; border-collapse:collapse; max-width:100%; }
th,td { border:1px solid var(--border); padding:.4rem .8rem; }
tr:nth-child(even) td { background:var(--code-bg); }
img { max-width:100%; }
hr { border:0; border-top:1px solid var(--border); margin:2rem 0; }
.unlinked { color:var(--muted); }
@media (max-width: 900px) {
  .layout { display:block; }
  nav { position:static; width:auto; height:auto; max-height:40vh; border-right:0;
    border-bottom:1px solid var(--border); }
  main { padding:3rem 1rem 4rem; }
}
"""

# Runs in <head> so the right language is visible before first paint.
JS = """
(function () {
  var root = document.documentElement;
  function setLang(lang, save) {
    root.setAttribute("data-lang", lang);
    root.lang = lang === "zh" ? "zh-CN" : "en";
    if (save) { try { localStorage.setItem("pp-lang", lang); } catch (e) {} }
  }
  var stored = null;
  try { stored = localStorage.getItem("pp-lang"); } catch (e) {}
  var query = new URLSearchParams(location.search).get("lang");
  setLang(query === "zh" || query === "en" ? query : stored === "zh" ? "zh" : "en", false);
  document.addEventListener("click", function (event) {
    var link = event.target.closest("[data-lang]");
    if (!link || link === root) return;
    event.preventDefault();
    setLang(link.getAttribute("data-lang"), true);
    window.scrollTo(0, 0);
  });
})();
"""

EXTERNAL_PREFIXES = ("http://", "https://", "mailto:", "data:")
HTML_HREF = re.compile(r'href="([^"]*)"')
HTML_SRC = re.compile(r'src="([^"]*)"')
HTML_LANG_LINK = re.compile(
    r'<a href="(?:docs/)?guide(?:\.zh-CN)?\.md(?:#[^"]*)?">(.*?)</a>', re.DOTALL
)
HTML_DEAD_LINK = re.compile(
    r'<a href="(?!#|https?:|mailto:|data:)[^"]*">(.*?)</a>', re.DOTALL
)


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
    html = HTML_DEAD_LINK.sub(r'<span class="unlinked">\1</span>', html)
    return HTML_SRC.sub(
        lambda m: f'src="{data_uri(m.group(1), base) or m.group(1)}"',
        html,
    )


def rewrite_tokens(tokens: list[Token], prefix: str, base: Path) -> None:
    """Prefix in-page anchors, inline local images, and neutralise dead relative links.

    Relative links (e.g. `../README.md`, `subagents.md`) do not exist under the
    nginx root, so they are rendered as plain text instead of producing 404s.
    Links between the two guide files become language switches.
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
                elif href.split("#", 1)[0] in (
                    "guide.md",
                    "guide.zh-CN.md",
                    "docs/guide.md",
                    "docs/guide.zh-CN.md",
                ):
                    lang = "zh" if "zh-CN" in href else "en"
                    child.attrs = {"href": "#", "data-lang": lang}
                else:
                    dead = True
                    child.type, child.tag = "span_open", "span"
                    child.attrs = {"class": "unlinked"}
            elif child.type == "link_close" and dead:
                child.type, child.tag = "span_close", "span"
                dead = False


def render_nav(headings: list[tuple[int, str, str]], label: str) -> str:
    items = [h for h in headings if 2 <= h[0] <= 3]
    out = [f'<p class="nav-title">{escape(label)}</p>', "<ul>"]
    sub_open = False
    for idx, (level, slug, title) in enumerate(items):
        link = f'<a href="#{escape(slug)}">{escape(title)}</a>'
        if level == 2:
            if sub_open:
                out.append("</ul>")
                sub_open = False
            if idx:
                out.append("</li>")
            out.append(f'<li class="h2">{link}')
        else:
            if not sub_open:
                out.append("<ul>")
                sub_open = True
            out.append(f"<li>{link}</li>")
    if sub_open:
        out.append("</ul>")
    if items:
        out.append("</li>")
    out.append("</ul>")
    return "\n".join(out)


def render_doc(code: str, source: Path, nav_label: str) -> str:
    md = MarkdownIt("commonmark").enable("table")
    tokens = md.parse(source.read_text(encoding="utf-8"))
    headings = assign_heading_ids(tokens, code)
    rewrite_tokens(tokens, code, source)
    body = md.renderer.render(tokens, md.options, {})
    return (
        f'<div class="doc" data-doc="{code}">\n<div class="layout">\n'
        f'<nav aria-label="{escape(nav_label)}">\n{render_nav(headings, nav_label)}\n</nav>\n'
        f"<main>\n{body}</main>\n</div>\n</div>\n"
    )


def convert() -> str:
    docs = "".join(render_doc(code, src, label) for code, _, src, label in LANGS)
    return f"""<!DOCTYPE html>
<html lang="en" data-lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>pp Guide</title>
<style>{CSS}</style>
<script>{JS}</script>
</head>
<body>
<div class="lang-switch"><a href="#" data-lang="en">English</a><a href="#" data-lang="zh">中文</a></div>
{docs}</body>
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
    for _, _, source, _ in LANGS:
        if not source.is_file():
            print(f"error: input not found: {source}", file=sys.stderr)
            return 1
    html = convert()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(html, encoding="utf-8")
    print(f"tran2html: wrote {args.output} ({len(html)} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
