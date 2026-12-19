#!/bin/bash
set -eo pipefail

# prek hides unstaged edits. In CI the index holds the PR merge commit.
base=$(git rev-parse --verify --end-of-options "${DOCS_BASE-HEAD}^{commit}")
git diff --cached --name-only -z --diff-filter=AMR "$base" -- '*.md' | {
    files=()
    while IFS= read -r -d '' file; do
        files+=("$file")
    done
    # With no paths kennlint would check every tracked document.
    if ((${#files[@]})); then
        go run go.kenn.io/kit/cmd/kennlint@v0.71.0 frontmatter \
            -changed "$base" -exclude 'LICENSES/**' -- "${files[@]}" || {
                echo 'Add the Kit OKF header or refresh generated.at in UTC after a meaningful edit. See docs/README.md.' >&2
                exit 1
            }
    fi
}
