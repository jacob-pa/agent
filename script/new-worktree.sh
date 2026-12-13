#!/usr/bin/env bash
set -euo pipefail

# Usage: script/new-worktree.sh <branch> [cache-source-checkout]
#
# Each worktree gets its own target folders, copied from a warm checkout. On a filesystem with
# reflinks (XFS, btrfs, APFS) the copy takes seconds and shares disk blocks until a build rewrites
# them. A target folder shared through a symlink makes concurrent cargo runs wait on one lock, lets
# one worktree's `cargo clean` wipe every worktree's cache, and leaks paths between worktrees.

TARGET_DIRS=(target crates/runner-embedded/target crates/runner-esp32/target)

main() {
    local branch="${1:?usage: script/new-worktree.sh <branch> [cache-source-checkout]}"
    local main_checkout
    main_checkout="$(git rev-parse --path-format=absolute --git-common-dir | xargs dirname)"
    local source="${2:-$main_checkout}"
    local worktree="$main_checkout-$branch"
    git worktree add -b "$branch" "$worktree" master
    copy_target_dirs "$source" "$worktree"
    echo "Worktree ready: $worktree"
}

copy_target_dirs() {
    local source="$1" worktree="$2"
    for dir in "${TARGET_DIRS[@]}"; do
        copy_target_dir "$source/$dir" "$worktree/$dir"
    done
}

copy_target_dir() {
    local from="$1" to="$2"
    if [[ ! -d "$from" ]]; then
        echo "No build cache at $from: the first build will be cold."
        return
    fi
    if ! cp -a --reflink=always "$from" "$to" 2>/dev/null; then
        rm -rf "$to"
        echo "This filesystem cannot reflink $from: the first build will be cold."
    fi
}

main "$@"
