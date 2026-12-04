#!/usr/bin/env bash
# Copyright (c) 2026 Pagos Cube LLC
# SPDX-License-Identifier: Apache-2.0 OR MIT
# Usage: tools/md2pdf.sh <input.md> [output.pdf]
# Markdown -> HTML (pandoc, mermaid fences kept live) -> PDF (headless Chrome, diagrams rendered).
#
# mermaid is loaded from a CDN, pinned to one exact version and checked by a Subresource Integrity hash: Chrome
# refuses the script if its bytes differ. The hash is the SHA-384 of mermaid@11.17.2's dist/mermaid.min.js, whose
# bytes equal the npm tarball's (registry integrity sha512-V6K3C8EBdEsPFZXSKMJe6ppQOENxuHARr9GvHX4hh47lAbhMRD9qf4oEK7LoaRQxULMa80/qt5gHO73aCleBBg==).
# To move to another version, take the new file's hash:
#   curl -sSfL https://cdn.jsdelivr.net/npm/mermaid@<version>/dist/mermaid.min.js | openssl dgst -sha384 -binary | openssl base64 -A
#
# Chrome runs with its sandbox. Some environments (a container running as root, with no user namespaces) cannot
# start it that way; there, and only there, MD2PDF_NO_SANDBOX=1 turns the sandbox off, with a warning. Use it
# only on documents you wrote or trust: the page runs with no sandbox around it.
set -euo pipefail
IN="$1"; OUT="${2:-${IN%.md}.pdf}"
HERE="$(cd "$(dirname "$0")" && pwd)"
TMP="$(mktemp -d)"; HTML="$TMP/doc.html"
CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
HEAD="$TMP/head.html"
cat > "$HEAD" <<'H'
<style>$CSS$</style>
<script src="https://cdn.jsdelivr.net/npm/mermaid@11.17.2/dist/mermaid.min.js"
  integrity="sha384-EOXBFmc3gx5mb+vn0vPvvGqACToJD24hhacX5Yx+8NUUQrHIle/Qi5Bg9o3zKwW2" crossorigin="anonymous"></script>
<script>
  mermaid.initialize({ startOnLoad: false, theme: "neutral", securityLevel: "loose",
    themeVariables: { fontSize: "22px", fontFamily: "Helvetica, Arial, sans-serif" },
    flowchart: { useMaxWidth: true, htmlLabels: true, nodeSpacing: 40, rankSpacing: 50, curve: "basis", padding: 12 },
    sequence: { useMaxWidth: true, wrap: true, width: 130, actorMargin: 30, messageFontSize: 20, actorFontSize: 20, noteFontSize: 18, messageMargin: 34, boxMargin: 8 } });
  // Render sequentially with explicit ids: mermaid's default ids are time-based and collide
  // under headless virtual time when a page holds more than one diagram. A classic script runs before the page
  // body exists (a module would be deferred), so it waits for the document.
  document.addEventListener("DOMContentLoaded", async () => {
    let k = 0;
    for (const el of document.querySelectorAll("pre.mermaid")) {
      const { svg } = await mermaid.render("mmd-" + (k++), el.textContent);
      el.innerHTML = svg;
    }
    document.documentElement.setAttribute("data-mermaid-done", "1");
  });
</script>
H
# inline the CSS
python3 - "$HEAD" "$HERE/print.css" <<'PY'
import sys; h=open(sys.argv[1]).read(); c=open(sys.argv[2]).read(); open(sys.argv[1],'w').write(h.replace('$CSS$',c))
PY
pandoc "$IN" -f gfm+yaml_metadata_block -t html5 --standalone --toc --toc-depth=2 \
  --lua-filter "$HERE/mermaid.lua" --include-in-header "$HEAD" \
  --metadata pagetitle="$(basename "${IN%.md}")" -o "$HTML"
# Render the YAML front matter (pandoc drops unknown keys) as a small block after the H1.
python3 - "$IN" "$HTML" <<'PY'
import sys,re
md=open(sys.argv[1]).read(); html=open(sys.argv[2]).read()
m=re.match(r'^---\n(.*?)\n---\n',md,re.S)
if m:
    items=[l.split(':',1) for l in m.group(1).splitlines() if ':' in l]
    block='<dl class="frontmatter">'+''.join(f'<dt>{k.strip()}</dt><dd>{v.strip()}</dd>' for k,v in items)+'</dl>'
    html=re.sub(r'(</h1>)',r'\1'+block,html,count=1)
    open(sys.argv[2],'w').write(html)
PY
CHROME_FLAGS=(--headless=new --disable-gpu --run-all-compositor-stages-before-draw
  --virtual-time-budget=30000 --no-pdf-header-footer)
if [ "${MD2PDF_NO_SANDBOX:-}" = 1 ]; then
  echo "WARNING: MD2PDF_NO_SANDBOX=1: Chrome runs WITHOUT its sandbox. Render only documents you trust." >&2
  CHROME_FLAGS+=(--no-sandbox)
fi
"$CHROME" "${CHROME_FLAGS[@]}" --print-to-pdf="$OUT" "file://$HTML" 2>/dev/null
echo "wrote $OUT"; rm -rf "$TMP"
