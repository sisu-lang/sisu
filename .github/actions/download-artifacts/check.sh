#!/usr/bin/env bash
# Verifies that all expected artifact files exist after a download attempt.
# Keeps plain bash 3.2 syntax because macOS runners ship bash 3.2 and clean-machine containers
# have no Python.
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "Usage: check.sh <attempt> <wait_seconds>" >&2
    exit 1
fi

attempt=$1
wait_seconds=$2
dir=${DOWNLOAD_PATH:-}
expected=${EXPECTED_FILES:-}
output_file=${GITHUB_OUTPUT:-}

if [[ -z "$dir" ]]; then
    echo "DOWNLOAD_PATH must not be empty" >&2
    exit 1
fi

if [[ ! "$attempt" =~ ^[1-9][0-9]*$ ]]; then
    echo "attempt must be a positive integer: $attempt" >&2
    exit 1
fi

if [[ ! "$wait_seconds" =~ ^[0-9]+$ ]]; then
    echo "wait_seconds must be a non-negative integer: $wait_seconds" >&2
    exit 1
fi

# Flatten whitespace before checking emptiness so multiline input splits cleanly on bash 3.2.
flat=${expected//[[:space:]]/ }
if [[ -z "${flat// /}" ]]; then
    echo "EXPECTED_FILES must not be empty" >&2
    exit 1
fi

IFS=' ' read -r -a expected_files <<< "$flat"

# Track missing names in a string so bash 3.2 with `set -u` never expands an empty array.
missing=""
for name in "${expected_files[@]}"; do
    if [[ ! -f "$dir/$name" ]]; then
        missing="${missing:+$missing }$name"
    fi
done

if [[ -z "$missing" ]]; then
    if [[ -n "$output_file" ]]; then
        printf 'ready=true\n' >> "$output_file"
    fi
    exit 0
fi

# Force base 10 so leading zeros such as `08` do not trigger octal parse errors.
if (( 10#$wait_seconds == 0 )); then
    printf 'Missing expected files after attempt %s: %s\n' "$attempt" "$missing" >&2
    exit 1
fi

printf 'Missing expected files after attempt %s: %s; waiting %ss before retry\n' \
    "$attempt" "$missing" "$wait_seconds"
sleep "$wait_seconds"
if [[ -n "$output_file" ]]; then
    printf 'ready=false\n' >> "$output_file"
fi
