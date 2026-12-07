#!/usr/bin/env bash
set -euo pipefail

base_ref="${1:-origin/main}"
git fetch origin "${base_ref#origin/}" --depth=1

mapfile -t files < <(git diff --name-only --diff-filter=ACMRT "${base_ref}...HEAD" -- '*.rs')

if (("${#files[@]}" == 0)); then
  echo "No changed Rust files to format-check."
  exit 0
fi

for file in "${files[@]}"; do
  if [[ -f "$file" ]]; then
    echo "Checking $file"
    rustfmt --check --edition 2024 "$file"
  fi
done
