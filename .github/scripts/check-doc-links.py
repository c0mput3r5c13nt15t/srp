#!/usr/bin/env python3
"""Check the relative links of the built documentation website.

Usage: check-doc-links.py <book directory>   (e.g. target/book)

Every relative href in every HTML page must point to an existing file and,
if it has a fragment, to an existing id in that file. External links are
not checked. Exits with 1 if a link is broken.
"""

import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit


class Page(HTMLParser):
    def __init__(self):
        super().__init__()
        self.links = []
        self.ids = set()

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if attrs.get("id"):
            self.ids.add(attrs["id"])
        if tag == "a" and attrs.get("href"):
            self.links.append(attrs["href"])


def parse(path, cache={}):
    if path not in cache:
        page = Page()
        page.feed(path.read_text(encoding="utf-8"))
        cache[path] = page
    return cache[path]


def main():
    root = Path(sys.argv[1]).resolve()
    broken = []
    pages = sorted(root.rglob("*.html"))
    # print.html repeats every page with rewritten links; skip it.
    pages = [p for p in pages if p.name not in ("print.html", "404.html")]
    for page_path in pages:
        for href in parse(page_path).links:
            url = urlsplit(href)
            if url.scheme or url.netloc or href.startswith(("mailto:", "javascript:")):
                continue
            target = page_path if not url.path else (page_path.parent / unquote(url.path)).resolve()
            if target.is_dir():
                target = target / "index.html"
            where = f"{page_path.relative_to(root)}: {href}"
            if not target.is_file():
                broken.append(f"{where} (no such file)")
            elif url.fragment and target.suffix == ".html":
                if unquote(url.fragment) not in parse(target).ids:
                    broken.append(f"{where} (no such anchor)")
    for line in broken:
        print(f"::error::broken link in {line}")
    print(f"{len(pages)} pages checked, {len(broken)} broken link(s)")
    return 1 if broken else 0


if __name__ == "__main__":
    sys.exit(main())
