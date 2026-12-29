#!/usr/bin/env bash
# Tests for check-pr-formalities.sh. Uses a throwaway git repository.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/check-pr-formalities.sh"
repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q
git config user.name test
git config user.email test@example.com
git config commit.gpgsign false
git commit -q --allow-empty -m "chore: base"
base=$(git rev-parse HEAD)

failures=0
# check <pass|fail> <description> <branch> <title> [commit subject...]
check() {
    local expected=$1 description=$2 branch=$3 title=$4 result=pass
    shift 4
    git checkout -q --detach "$base"
    for subject in "$@"; do
        git commit -q --allow-empty -m "$subject"
    done
    BRANCH=$branch TITLE=$title BASE_SHA=$base HEAD_SHA=HEAD "$script" >output 2>&1 || result=fail
    if [[ "$result" == "$expected" ]]; then
        echo "ok: $description"
    else
        echo "FAILED: $description (expected $expected, got $result)"
        cat output
        failures=$((failures + 1))
    fi
}

branch=3-ci-commit-names
title="[PR] Check names"
check pass "valid names" "$branch" "$title" "fix: a" "feat(proxy): b" "ci!: c"
check fail "branch without issue number" "ci-commit-names" "$title" "fix: a"
check fail "branch without type" "3-names" "$title" "fix: a"
check fail "title without [PR]" "$branch" "Check names" "fix: a"
check fail "commit without type" "$branch" "$title" "Fixed stuff"
check fail "commit with unknown type" "$branch" "$title" "stuff: a"
check fail "one bad commit among good ones" "$branch" "$title" "fix: a" "Fixed stuff" "docs: b"
check fail "no commits" "$branch" "$title"

# Merge commits have no type prefix and are skipped.
git checkout -q --detach "$base"
git commit -q --allow-empty -m "fix: side"
side=$(git rev-parse HEAD)
git checkout -q --detach "$base"
git commit -q --allow-empty -m "fix: main"
git merge -q --no-ff -m "Merge branch 'side'" "$side"
if BRANCH=$branch TITLE=$title BASE_SHA=$base HEAD_SHA=HEAD "$script" >output 2>&1; then
    echo "ok: merge commit is skipped"
else
    echo "FAILED: merge commit is skipped"
    cat output
    failures=$((failures + 1))
fi

if ((failures > 0)); then
    echo "$failures test(s) failed"
    exit 1
fi
