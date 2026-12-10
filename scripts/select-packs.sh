#!/usr/bin/env bash
# Selects the packs CI should test as a compact JSON array of
# {name, tier, path, has_rust} objects sorted by name.
#
# Usage:
#   scripts/select-packs.sh --all [--repo-root <dir>]
#   scripts/select-packs.sh --changed-files <file|-> [--nul] [--repo-root <dir>]
#
# In --changed-files mode, changed paths are classified fail-closed:
#   - packs/(core|experimental)/<name>/... selects <name> and every pack that
#     transitively depends on <name> (including cross-pack test dependencies).
#   - README.md, .gitignore, .github/workflows/publish.yml, and proofs/*
#     (except proofs/families.schema.json, which plugin conformance tests read)
#     do not affect pack builds or tests.
#   - Any other path (CI workflow, scripts/, Makefile, scenarios/, .cargo/,
#     rust-toolchain.toml, proofs/families.schema.json, etc.) selects all packs.
set -euo pipefail

mode=""
changed_file=""
nul_delimited=false
repo_root="."

while (( $# > 0 )); do
  case "$1" in
    --all)
      [[ -z "$mode" ]] || { echo "specify only one of --all or --changed-files" >&2; exit 2; }
      mode="all"
      shift
      ;;
    --changed-files)
      [[ -z "$mode" ]] || { echo "specify only one of --all or --changed-files" >&2; exit 2; }
      [[ $# -ge 2 ]] || { echo "--changed-files requires a file path or '-'" >&2; exit 2; }
      mode="changed"
      changed_file="$2"
      shift 2
      ;;
    --nul|-z)
      nul_delimited=true
      shift
      ;;
    --repo-root)
      [[ $# -ge 2 ]] || { echo "--repo-root requires a directory" >&2; exit 2; }
      repo_root="$2"
      shift 2
      ;;
    *)
      echo "unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

[[ -n "$mode" ]] || {
  echo "usage: $0 (--all | --changed-files <file|-> [--nul]) [--repo-root <dir>]" >&2
  exit 2
}

# Open the changed-files stream before changing directories so relative paths,
# leading-dash filenames, process substitutions (<(...)), and NUL-delimited
# inputs all work cleanly.
if [[ "$mode" == "changed" ]]; then
  if [[ "$changed_file" == "-" ]]; then
    exec 3<&0
  else
    [[ -r "$changed_file" ]] || { echo "changed files list not readable: $changed_file" >&2; exit 2; }
    exec 3< "$changed_file"
  fi
fi

CDPATH='' cd -- "$repo_root"

shopt -s nullglob

# Every subdirectory under packs/core or packs/experimental must hold a
# manifest.json so a misnamed or deleted manifest fails CI instead of silently
# dropping out of the matrix (and publish.yml's live pack set).
for dir in packs/core/*/ packs/experimental/*/; do
  dir="${dir%/}"
  [[ -f "$dir/manifest.json" ]] || {
    echo "::error::Directory $dir has no manifest.json." >&2
    exit 1
  }
done

manifests=(packs/core/*/manifest.json packs/experimental/*/manifest.json)
(( ${#manifests[@]} > 0 )) || {
  echo "::error::No packs under packs/core or packs/experimental." >&2
  exit 1
}

# Validate each manifest individually: jq -n '[inputs | ...]' skips empty files,
# and publish.yml requires pack names matching ^[a-z][a-z0-9_]*$ to agree with
# their directory name.
for manifest in "${manifests[@]}"; do
  dir="${manifest%/manifest.json}"
  dir_name="${dir##*/}"
  if [[ ! "$dir_name" =~ ^[a-z][a-z0-9_]*$ ]]; then
    echo "::error::Invalid pack directory name '$dir_name' ($manifest)." >&2
    exit 1
  fi
  if ! declared_name="$(jq -esr '
    if length == 1 and (.[0] | type == "object") and (.[0].name | type == "string") then
      .[0].name
    else
      error("manifest must be a single JSON object with a string name")
    end
  ' "$manifest" 2>/dev/null)"; then
    echo "::error::$manifest must contain a single JSON object with a string .name." >&2
    exit 1
  fi
  if [[ "$declared_name" != "$dir_name" ]]; then
    echo "::error::$manifest declares name '$declared_name', which does not match directory '$dir_name'." >&2
    exit 1
  fi
done

# One entry per pack: its name, its tier (core or experimental), its directory,
# its dependencies (normalized to pack name, including cross-pack test edges),
# and whether it ships Rust plugins directly. A pack is published by name, so a
# name is in one tier.
# Cross-pack test dependencies not declared in manifest.json:
#   - packs/core/charts/plugins/charts/source/pipeline_tests.rs reads data_tables test fixtures
#   - packs/core/data_tables/plugins/data_tables/tools/wasm_check.py builds and invokes charts
all_meta="$(jq -nc '
  {"charts": ["data_tables"], "data_tables": ["charts"]} as $extra_deps
  | [ inputs
      | (input_filename | split("/")[2]) as $name
      | {
          path: (input_filename | sub("/manifest\\.json$"; "")),
          tier: (input_filename | split("/")[1]),
          name: $name,
          deps: (([(.dependencies // [])[] | split("/") | last] + ($extra_deps[$name] // [])) | unique),
          direct_rust: ((.plugins // []) | any(.language == "rust"))
        }
    ]
  | sort_by(.name)
' "${manifests[@]}")"

duplicates="$(jq -r '[.[].name] | group_by(.) | map(select(length > 1) | .[0]) | join(" ")' <<<"$all_meta")"
[[ -z "$duplicates" ]] || {
  echo "::error::Packs in both tiers: $duplicates." >&2
  exit 1
}

# Propagate has_rust across dependencies: scripts/test-pack.sh builds every
# dependency pack before installing it, so a pack depending on a Rust plugin
# pack also compiles Rust during CI.
all_packs="$(jq -c '
  . as $all
  | ([.[] | select(.direct_rust) | {key: .name, value: true}] | from_entries) as $init
  | ($init | until(
      . as $rust
      | ([$all[] | select(($rust[.name] // false | not) and (.deps | any($rust[.] // false))) | .name] | length) == 0;
      . as $rust
      | reduce ($all[] | select(.deps | any($rust[.] // false)) | .name) as $n ($rust; .[$n] = true)
    )) as $rust_set
  | map({name, tier, path, has_rust: ($rust_set[.name] // false)})
' <<<"$all_meta")"

if [[ "$mode" == "all" ]]; then
  echo "Selected all $(jq 'length' <<<"$all_packs") packs." >&2
  printf '%s\n' "$all_packs"
  exit 0
fi

full_rebuild=false
trigger_reason=""
changed_names=()
re_pack='^packs/(core|experimental)/([^/]+)/.+$'

classify_path() {
  local path="$1"
  path="${path%$'\r'}"
  while [[ "$path" == ./* ]]; do
    path="${path#./}"
  done
  [[ -n "$path" ]] || return 0

  case "/$path/" in
    */../*)
      full_rebuild=true
      trigger_reason="parent-traversal path"
      return 1
      ;;
  esac

  if [[ "$path" =~ $re_pack ]]; then
    changed_names+=("${BASH_REMATCH[2]}")
  elif [[ "$path" == "proofs/families.schema.json" ]]; then
    full_rebuild=true
    trigger_reason="proofs/families.schema.json"
    return 1
  elif [[ "$path" == "README.md" || "$path" == ".gitignore" || "$path" == ".github/workflows/publish.yml" || "$path" == proofs/* ]]; then
    return 0
  else
    full_rebuild=true
    trigger_reason="shared/non-pack path"
    return 1
  fi
}

if [[ "$nul_delimited" == "true" ]]; then
  while IFS= read -r -d '' raw_path <&3; do
    classify_path "$raw_path" || break
  done
else
  while IFS= read -r raw_path <&3 || [[ -n "$raw_path" ]]; do
    classify_path "$raw_path" || break
  done
fi
exec 3<&-

if [[ "$full_rebuild" == "true" ]]; then
  echo "Full pack matrix triggered by ${trigger_reason}." >&2
  printf '%s\n' "$all_packs"
  exit 0
fi

if (( ${#changed_names[@]} == 0 )); then
  echo "No pack-affecting paths changed; selecting 0 packs." >&2
  printf '[]\n'
  exit 0
fi

changed_json="$(printf '%s\n' "${changed_names[@]}" | jq -Rsc 'split("\n") | map(select(. != "")) | unique')"

# Expand to transitive reverse dependents so changes to a dependency pack
# re-test every pack that installs or cross-tests it.
selected="$(jq -c --argjson changed "$changed_json" --argjson packs "$all_packs" '
  . as $all
  | ($changed | map({key: ., value: true}) | from_entries) as $seed
  | ($seed | until(
      . as $sel
      | ([$all[] | select(($sel[.name] // false | not) and (.deps | any($sel[.] // false))) | .name] | length) == 0;
      . as $sel
      | reduce ($all[] | select(.deps | any($sel[.] // false)) | .name) as $n ($sel; .[$n] = true)
    )) as $sel_set
  | [$packs[] | select($sel_set[.name] // false)]
' <<<"$all_meta")"

selected_names="$(jq -r '[.[].name] | join(", ")' <<<"$selected")"
echo "Selected $(jq 'length' <<<"$selected") pack(s): ${selected_names:-none}" >&2
printf '%s\n' "$selected"
