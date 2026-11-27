#!/usr/bin/env bash
# Render the Markdown deliverables in docs/ to PDF (and slides to PPTX).
# Needs pandoc and typst on the host.
set -euo pipefail
cd "$(dirname "$0")/../docs"

for doc in survey report; do
    [[ -f $doc.md ]] || continue
    pandoc "$doc.md" -o "$doc.pdf" --pdf-engine=typst \
        -V mainfont="Helvetica Neue" -V fontsize=10.5pt -V margin-x=2cm -V margin-y=2cm \
        --toc --toc-depth=1
done

for deck in survey-slides final-slides; do
    [[ -f $deck.md ]] || continue
    pandoc "$deck.md" -o "$deck.pptx"
done
