#!/bin/sh
# The skill and both plugin hosts share this entry point. Keep stdout and stdin
# exclusively for the CLI or the MCP transport, including on a cold start.
set -eu

fail() {
    printf 'artifactize: %s\n' "$*" >&2
    exit 1
}

# Git aliases run at the top of the worktree and export repository-specific
# variables. Don't let the bootstrap repository override the caller's --repo.
case ${GIT_CONFIG_PARAMETERS-} in
    *alias.artifactize*) unset GIT_DIR GIT_PREFIX GIT_CONFIG_PARAMETERS GIT_EXEC_PATH ;;
esac

compatible() {
    help=$("$1" run show --help </dev/null 2>/dev/null) || return 1
    case $help in *verify_url*) return 0 ;; *) return 1 ;; esac
}

installed=$(command -v artifactize || :)
if [ -n "$installed" ] && compatible "$installed"; then
    exec "$installed" "$@"
fi

case $(uname -m) in
    x86_64|amd64) cpu=x86_64 ;;
    arm64|aarch64) cpu=aarch64 ;;
    *) fail "no runtime for $(uname -m)" ;;
esac
prefix=artifactize
suffix=tar.gz
exe=
case $(uname -s) in
    Linux) target=$cpu-unknown-linux-musl; cache=${XDG_CACHE_HOME:-"$HOME/.cache"} ;;
    Darwin) target=$cpu-apple-darwin; cache=$HOME/Library/Caches ;;
    MINGW*|MSYS*)
        [ "$cpu" = x86_64 ] || fail 'the Windows runtime requires x64'
        target=x86_64-pc-windows-msvc
        cache=$(cygpath -u "${LOCALAPPDATA:?LOCALAPPDATA is not set}")
        prefix=artifactize-runtime
        suffix=zip
        exe=.exe
        ;;
    *) fail "no runtime for $(uname -s)" ;;
esac
case $cache in /*) ;; *) fail 'the user cache path must be absolute' ;; esac
cache=$cache/artifactize/runtime/$target
for binary in "$cache"/"$prefix"-v*-"$target"/artifactize"$exe"; do
    if [ -f "$binary" ] && compatible "$binary"; then
        exec "$binary" "$@"
    fi
done

fetch() {
    curl -q --proto '=https' -fsSL "$@" </dev/null ||
        fail 'cannot download the runtime from GitHub Releases; check network access and host policy'
}

# Resolve latest once: a release published between the two downloads must
# never pair an archive with another release's checksum.
releases=https://github.com/lhj6102/artifactize/releases
latest=$(fetch -I -o /dev/null -w '%{url_effective}' "$releases/latest")
version=${latest##*/v}
case $version in ''|*[!0-9A-Za-z.+-]*) fail "unexpected release tag: $latest" ;; esac
name=$prefix-v$version-$target
archive=$name.$suffix
url=$releases/download/v$version/$archive

# Stage privately on the same filesystem. Concurrent hosts can each finish a
# cold start without overwriting an executable that another host is running.
mask=$(umask)
umask 077
mkdir -p "$cache"
stage=$(mktemp -d "$cache/.incoming.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
printf 'artifactize: downloading runtime %s for %s\n' "$version" "$target" >&2
fetch -o "$stage/$archive.sha256" "$url.sha256"
fetch -o "$stage/$archive" "$url"
if command -v sha256sum >/dev/null 2>&1; then
    digest=$(sha256sum <"$stage/$archive")
else
    digest=$(shasum -a 256 <"$stage/$archive")
fi
[ "$(cat "$stage/$archive.sha256")" = "${digest%% *}  $archive" ] || fail "SHA-256 mismatch for $archive"
case $suffix in
    zip) unzip -q "$stage/$archive" "$name/artifactize.exe" "$name/artifactize-tools.exe" -d "$stage" ;;
    *) tar -xzf "$stage/$archive" -C "$stage" "$name/artifactize" "$name/artifactize-tools" ;;
esac
for command in artifactize artifactize-tools; do
    program=$stage/$name/$command$exe
    [ "$("$program" --version </dev/null)" = "$command $version" ] || fail "cannot run $command $version; check host policy"
done
compatible "$stage/$name/artifactize$exe" || fail "release $version does not support browser links"
ready=$cache/$name
if ! mv "$stage/$name" "$cache/" 2>/dev/null; then
    # Another agent may have published the complete directory since our probe.
    compatible "$ready/artifactize$exe" || fail "cannot cache runtime in $ready"
fi
rm -rf "$stage"
trap - EXIT HUP INT TERM
umask "$mask"
exec "$ready/artifactize$exe" "$@"
