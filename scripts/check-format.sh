#!/usr/bin/env bash
set -euo pipefail

base_ref="${1:-origin/main}"
git fetch origin "${base_ref#origin/}" --depth=1

found=0
while IFS= read -r file; do
  [[ -z "$file" ]] && continue
  found=1
  if [[ -f "$file" ]]; then
    echo "Checking $file"
    rustfmt --check --edition 2024 < "$file"
  fi
done < <(git diff --name-only --diff-filter=ACMRT "${base_ref}...HEAD" -- '*.rs')

if [[ "$found" -eq 0 ]]; then
  echo "No changed Rust files to format-check."
fi
