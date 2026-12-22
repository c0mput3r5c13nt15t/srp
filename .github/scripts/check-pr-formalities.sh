#!/usr/bin/env bash
# Check the naming conventions of a pull request (see CONTRIBUTING.md, #3).
#
# Environment: BRANCH, TITLE, BASE_SHA, HEAD_SHA, and optionally
# STRICT_COMMITS=true to fail (instead of warn) on bad commit subjects.
# Locally, e.g.:
#   BRANCH=$(git branch --show-current) TITLE="[PR] Test" \
#   BASE_SHA=$(git merge-base origin/main HEAD) HEAD_SHA=HEAD \
#   .github/scripts/check-pr-formalities.sh
set -uo pipefail

errors=0
warnings=0
fail() {
    echo "::error::$1"
    errors=$((errors + 1))
}
warn() {
    echo "::warning::$1"
    warnings=$((warnings + 1))
}

# Branch: <issue-number>-<type>-<short-slug>, e.g. 19-feature-systemd-service
branch_re='^[0-9]+-[a-z]+(-[a-z0-9]+)+$'
if [[ ! "$BRANCH" =~ $branch_re ]]; then
    fail "branch name '$BRANCH' does not match <issue-number>-<type>-<short-slug> (e.g. 19-feature-systemd-service)"
fi

# Title: starts with [PR]
if [[ "$TITLE" != "[PR] "* ]]; then
    fail "pull request title must start with '[PR] '"
fi

# Commits: <type>[(scope)][!]: <subject>; merge commits are skipped.
# Only a warning by default: branches from before this check contain older
# commit subjects. Set STRICT_COMMITS=true once they are merged.
report=warn
[[ "${STRICT_COMMITS:-false}" == true ]] && report=fail
types='feat|fix|refactor|perf|test|docs|ci|build|chore|style|revert'
commit_re="^($types)(\([a-z0-9_/.-]+\))?!?: .+"
count=0
while IFS= read -r line; do
    sha=${line%% *}
    subject=${line#* }
    count=$((count + 1))
    if [[ ! "$subject" =~ $commit_re ]]; then
        $report "commit ${sha:0:7} '$subject': subject must start with a type ($types), e.g. 'fix(proxy): …'"
    fi
done < <(git log --no-merges --format='%H %s' "$BASE_SHA..$HEAD_SHA")

if ((count == 0)); then
    fail "no commits between base and head"
fi

if ((errors > 0)); then
    echo "$errors problem(s) found; see CONTRIBUTING.md, section 'Branches, commits and pull requests'."
    exit 1
fi
echo "branch and title OK; $count commit(s) checked, $warnings warning(s)"
