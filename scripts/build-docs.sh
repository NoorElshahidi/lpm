#!/usr/bin/env bash
# Build the PDF deliverables from LaTeX (needs tectonic). The survey and final
# presentations (docs/*-presentation.pdf/.pptx) are built from their slide decks.
set -euo pipefail
cd "$(dirname "$0")/../docs"

for doc in survey report; do
    [[ -f $doc.tex ]] && tectonic -X compile "$doc.tex"
done
exit 0
