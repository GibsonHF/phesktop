#!/bin/sh
# Validates Conventional Commits v1.0.0 messages and branch naming conventions.
# Shared between local git hooks (.githooks/) and GitHub Actions (.github/workflows/ci.yml).
set -eu

COMMIT_REGEX='^(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)(\([a-z0-9][a-z0-9._/-]*\))?(!)?: [^[:space:]].*$'
BRANCH_REGEX='^(main|master|develop|(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert|hotfix|release)/[a-z0-9][a-z0-9._-]*|(dependabot|renovate)/[A-Za-z0-9._/-]+)$'

print_commit_help() {
  cat >&2 <<'EOF'
Expected Conventional Commits format:
  <type>(<optional-scope>): <description>
  <type>!: <breaking change description>

Allowed types:
  feat, fix, docs, style, refactor, perf, test, build, ci, chore, revert

Examples:
  feat(sigscan): add PE32+ import table patcher for Windows
  fix(installer): handle missing Phoenix binary cleanly
  ci: enforce Conventional Commits and branch naming
EOF
}

print_branch_help() {
  cat >&2 <<'EOF'
Expected branch naming format:
  <type>/<short-kebab-description>

Allowed prefixes:
  feat/, fix/, docs/, style/, refactor/, perf/, test/, build/, ci/, chore/, revert/, hotfix/, release/

Examples:
  feat/windows-pe-patcher
  fix/macos-gatekeeper-docs
  chore/update-wry-tao
  release/v0.1.0
EOF
}

validate_subject() {
  subject="$1"
  # Allow standard git-generated merge and revert commits.
  case "$subject" in
    "Merge "*|"Revert \""*)
      return 0
      ;;
  esac
  if printf '%s\n' "$subject" | grep -Eq "$COMMIT_REGEX"; then
    return 0
  fi
  echo "Invalid commit message: '$subject'" >&2
  print_commit_help
  return 1
}

validate_branch() {
  branch="$1"
  if [ -z "$branch" ]; then
    # Detached HEAD (e.g., tag push or bisect): skip branch check.
    return 0
  fi
  case "$branch" in
    *..*|*/|*.lock)
      echo "Invalid branch name: '$branch'" >&2
      print_branch_help
      return 1
      ;;
  esac
  if printf '%s\n' "$branch" | grep -Eq "$BRANCH_REGEX"; then
    return 0
  fi
  echo "Invalid branch name: '$branch'" >&2
  print_branch_help
  return 1
}

cmd="${1:-}"
case "$cmd" in
  commit-msg)
    msg_file="${2:-}"
    if [ -z "$msg_file" ] || [ ! -f "$msg_file" ]; then
      echo "Usage: $0 commit-msg <path-to-commit-msg-file>" >&2
      exit 2
    fi
    subject="$(awk '!/^#/ && NF { print; exit }' "$msg_file" | tr -d '\r')"
    if [ -z "$subject" ]; then
      echo "Empty commit message." >&2
      print_commit_help
      exit 1
    fi
    validate_subject "$subject"
    ;;
  subject)
    subject="${2:-}"
    if [ -z "$subject" ]; then
      echo "Empty subject." >&2
      print_commit_help
      exit 1
    fi
    validate_subject "$subject"
    ;;
  branch)
    validate_branch "${2:-}"
    ;;
  commit-range)
    range="${2:-}"
    if [ -z "$range" ]; then
      echo "Usage: $0 commit-range <git-rev-range>" >&2
      exit 2
    fi
    failed=0
    tmp_log="$(mktemp)"
    trap 'rm -f "$tmp_log"' EXIT
    git log --no-merges --format='%h %s' "$range" > "$tmp_log"
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      sha="${line%% *}"
      subj="${line#* }"
      if ! validate_subject "$subj"; then
        echo "  -> commit $sha failed Conventional Commits check" >&2
        failed=1
      fi
    done < "$tmp_log"
    exit "$failed"
    ;;
  *)
    echo "Usage: $0 {commit-msg <file>|subject <text>|branch <name>|commit-range <range>}" >&2
    exit 2
    ;;
esac
