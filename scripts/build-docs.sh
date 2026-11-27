#!/usr/bin/env bash
# Build the PDF deliverables from LaTeX (needs tectonic) and the Phase I
# slides from Markdown (needs pandoc).
set -euo pipefail
cd "$(dirname "$0")/../docs"

for doc in survey report; do
    [[ -f $doc.tex ]] && tectonic -X compile "$doc.tex"
done
[[ -f survey-slides.md ]] && pandoc survey-slides.md -o survey-slides.pptx
exit 0
