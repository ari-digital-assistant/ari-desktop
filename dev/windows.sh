#!/usr/bin/env bash
# Works on the Windows test machine from this one.
#
#   dev/windows.sh copy                  copy the code there
#   dev/windows.sh run PACKAGE [ARG...]  copy it, build PACKAGE, start it on the
#                                        desktop and show what it prints
#
# `ari-windows` is the machine's name in ~/.ssh/config, and someone has to be
# logged in to its desktop. Ctrl+C stops watching; the program keeps running
# until it's closed or the next `run`.
set -euo pipefail

host=ari-windows
here="$(cd "$(dirname "$0")/../.." && pwd)"
export GIT_SSH_COMMAND="ssh -o LogLevel=ERROR"

on_windows() {
    ssh -o LogLevel=ERROR "$host" "$1"
}

# A PowerShell string.
quoted() {
    printf "'%s'" "${1//\'/\'\'}"
}

# Sends a repo's files as they are now, uncommitted and new ones included, by
# way of a commit on no branch here. Git sends only what changed, and takes
# away there what was deleted here.
copy() {
    local repo=$1 index commit
    index="$(mktemp)"
    cp "$(git -C "$here/$repo" rev-parse --path-format=absolute --git-path index)" "$index"
    GIT_INDEX_FILE="$index" git -C "$here/$repo" add --all
    # Which engine ari-desktop builds with: the checkout beside it, where this
    # file says so.
    if [ "$repo" = ari-desktop ] && [ -f "$here/$repo/.cargo/config.toml" ]; then
        GIT_INDEX_FILE="$index" git -C "$here/$repo" add --force .cargo/config.toml
    fi
    # The translations, compiled here: Windows has no msgfmt. They land where
    # Ari looks for them, beside the folder it's built in.
    if [ "$repo" = ari-desktop ]; then
        GIT_INDEX_FILE="$index" git -C "$here/$repo" add --force target/share/locale
    fi
    commit="$(git -C "$here/$repo" commit-tree -m "Files as they are on the laptop" \
        "$(GIT_INDEX_FILE="$index" git -C "$here/$repo" write-tree)")"
    rm "$index"
    on_windows "git init --quiet Ari/$repo"
    git -C "$here/$repo" push --quiet --force --receive-pack="git receive-pack" \
        "$host:Ari/$repo" "$commit:refs/heads/laptop"
    on_windows "git -C Ari/$repo checkout --quiet --force --detach laptop; git -C Ari/$repo clean --quiet -fd"
}

copy_all() {
    just --justfile "$here/ari-desktop/Justfile" locales
    # The engine's tests read ari-skills' manifests.
    for repo in ari-engine ari-skills ari-desktop; do
        copy "$repo" &
    done
    for job in $(jobs -p); do
        wait "$job"
    done
}

case "${1-}" in
    copy)
        copy_all
        ;;
    run)
        package=${2:?which package?}
        shift 2
        arguments=""
        for argument in "$@"; do
            arguments+="${arguments:+,}$(quoted "$argument")"
        done
        copy_all
        on_windows "Set-ExecutionPolicy -Scope Process Bypass; & Ari/ari-desktop/dev/windows.ps1 $(quoted "$package") @($arguments); exit \$LASTEXITCODE"
        ;;
    *)
        sed -n '2,/^set /{/^set /d;s/^# \{0,1\}//;p}' "$0" >&2
        exit 2
        ;;
esac
