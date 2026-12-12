#!/bin/bash
# Turns a Git commit into a read-only btrfs snapshot for the sandbox, without
# its history. Run as quarry, in a full session (sudo machinectl shell quarry@).
#
#   snapshot.sh REPO COMMIT QDATA   make QDATA/snap/<commit ID>, print its path
#   snapshot.sh --delete SNAPSHOT   remove one
#
# REPO is a Git repository quarry can read, such as its mirror of an intake
# repo. The files belong to the agent's sub-UID (10001 in the container), and
# the snapshot is read-only, so not even an escaped agent can change it.
# Deleting needs the user_subvol_rm_allowed mount option.
set -euo pipefail

die() { echo "snapshot.sh: $*" >&2; exit 1; }

if [ "${1:-}" = --delete ]; then
  snap=${2:?usage: snapshot.sh --delete SNAPSHOT}
  btrfs subvolume delete "$snap"
  exit 0
fi

repo=${1:?usage: snapshot.sh REPO COMMIT QDATA}
commit=${2:?usage: snapshot.sh REPO COMMIT QDATA}
qdata=${3:?usage: snapshot.sh REPO COMMIT QDATA}

gitdir=$(git -C "$repo" rev-parse --absolute-git-dir)
sha=$(git --git-dir="$gitdir" rev-parse --verify --end-of-options "$commit^{commit}")
build=$qdata/build/$sha
snap=$qdata/snap/$sha

if [ -e "$snap" ]; then
  [ "$(btrfs property get -ts "$snap" ro)" = ro=true ] || die "$snap exists but isn't read-only"
  echo "$snap"
  exit 0
fi
[ -e "$build" ] && die "$build is left from an earlier attempt; delete it first"
mkdir -p "$qdata/build" "$qdata/snap"

btrfs subvolume create "$build" >/dev/null
# Check out through a temporary index rather than git archive, which would
# drop files marked export-ignore. Links and modes are kept.
index=$(mktemp)
trap 'rm -f "$index"' EXIT
GIT_INDEX_FILE=$index git --git-dir="$gitdir" read-tree "$sha"
GIT_INDEX_FILE=$index git --git-dir="$gitdir" --work-tree="$build" checkout-index --all
chmod 755 "$build"
podman unshare chown -R 10001:10001 "$build"
btrfs subvolume snapshot -r "$build" "$snap" >/dev/null
btrfs subvolume delete "$build" >/dev/null

[ "$(btrfs property get -ts "$snap" ro)" = ro=true ] || die "$snap isn't read-only"
echo "$snap"
