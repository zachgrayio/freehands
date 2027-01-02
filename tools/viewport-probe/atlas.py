"""Build a standalone, offline Rust/Blood review page from compare.py captures."""

import argparse
from html import escape
from itertools import groupby
import json
from pathlib import Path
import re


def color(name, default):
    if re.fullmatch("[0-9a-fA-F]{6}", name):
        return "#" + name
    if name != "default" and re.fullmatch("[a-z]+", name):
        return name
    return default


def paint(cell):
    text, fg, bg, bold, italic, underline, strike, reverse, _ = cell
    fg, bg = color(fg, "#fafafa"), color(bg, "#0c0915")
    if reverse:
        fg, bg = bg, fg
    style = f"background:{bg}"
    if text == " " and not (underline or strike):
        return style
    style += f";color:{fg}"
    if bold:
        style += ";font-weight:bold"
    if italic:
        style += ";font-style:italic"
    if underline or strike:
        style += (
            ";text-decoration:"
            + ("underline " if underline else "")
            + ("line-through" if strike else "")
        )
    return style


def frame(rows, reference):
    for row, other in zip(rows, reference, strict=True):

        def run(pair):
            cell, ref = pair
            style = paint(cell)
            # Keep the two independent counts visible even on blank rows.
            diff = "text" if cell[0] != ref[0] else "ink" if style != paint(ref) else ""
            return style, diff

        parts = []
        for (style, diff), cells in groupby(zip(row, other, strict=True), run):
            text = escape("".join(c[0] for c, _ in cells))
            parts.append(f'<span class="{diff}" style="{style}">{text}</span>')
        yield "".join(parts)


HEADER = """<!doctype html><meta charset="utf-8"><title>Freehands · PTY comparison</title>
<style>
body{margin:0;background:#191721;color:#eee;font:14px system-ui} header{display:flex;align-items:center;gap:1.5em;position:sticky;top:0;padding:12px;background:#252334} select{font:inherit;max-width:42vw} main{display:flex;gap:1em;padding:12px;width:max-content} pre{font:14px/1.3 monospace;font-variant-ligatures:none;margin:0} h3{margin:.25em 0 .75em} body:has(#stack:checked) main{display:block} body:has(#changes:checked) .text{box-shadow:inset 0 -2px #ff6477} body:has(#changes:checked) .ink{box-shadow:inset 0 -2px #e9c422}
</style><header><b>Freehands</b><select id="state" aria-label="Frame"></select>
<label><input id="stack" type="checkbox">Stack</label><label><input id="changes" type="checkbox">Highlight <span style="color:#ff6477">text</span> / <span style="color:#e9c422">style</span></label></header><main></main>"""
FOOTER = """<script>
const menu = document.querySelector('select'), area = document.querySelector('main');
for(const t of document.querySelectorAll('template')) menu.add(new Option(t.id.replace('/',' · '),t.id));
function show() {
  const frame = document.getElementById(location.hash.slice(1));
  if(frame instanceof HTMLTemplateElement) menu.value = frame.id;
  area.replaceChildren(document.getElementById(menu.value).content.cloneNode(true));
}
menu.onchange = () => location.hash = menu.value;
window.onhashchange = show;
show();
</script>"""


def render(root):
    count = 0
    with (root / "index.html").open("w", encoding="utf-8") as out:
        print(HEADER, file=out)
        for file in sorted((root / "rust").glob("*/*.json")):
            path = file.relative_to(root / "rust")
            port = root / "blood" / path
            if not port.exists():
                raise SystemExit(f"Missing paired frame: {port}")
            rows = json.loads(file.read_text())
            other = json.loads(port.read_text())
            key = escape(path.with_suffix("").as_posix())
            print(f'<template id="{key}">', file=out)
            for label, a, b in [("Rust", rows, other), ("Blood", other, rows)]:
                print(
                    f"<section><h3>{label}</h3><pre>"
                    + "\n".join(frame(a, b))
                    + "</pre></section>",
                    file=out,
                )
            print("</template>", file=out)
            count += 1
        if not count:
            raise SystemExit("No Rust frames found")
        print(FOOTER, file=out)
    print(f'{count} pairs in {root / "index.html"}')


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture_directory", type=Path)
    render(parser.parse_args().capture_directory)
