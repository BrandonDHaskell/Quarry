#!/bin/bash
# Turns a Git commit, or a prepared build's archive, into a read-only btrfs
# snapshot for the sandbox, without Git history. Run as quarry: run-task.sh calls it from the task service.
#
#   snapshot.sh REPO COMMIT QDATA [UID]   make QDATA/snap/<commit ID>, print its path
#   snapshot.sh ARCHIVE SHA256 QDATA [UID]  the same, as QDATA/snap/<SHA256>
#   snapshot.sh --delete SNAPSHOT         remove one
#
# UID is the agent's user in the container, 10001 (slot 0, the default) to
# 10004. For a UID other than 10001 the result is QDATA/snap/<commit ID>-u<UID>,
# a copy of the 10001 snapshot given to that user: each parallel agent needs
# source files of its own user (Stage 4). On btrfs the copy shares the
# original's data.
#
# REPO is a Git repository quarry can read, such as its mirror of an intake
# repo. ARCHIVE is a .tar file from stage-prepared.sh: a source with its
# finished build. It must match SHA256. File times are kept exactly, or make
# would build it all again. The files belong to the agent's sub-UID (10001 in the container), and
# the snapshot is read-only, so not even an escaped agent can change it.
# Deleting needs the user_subvol_rm_allowed mount option. A build folder left
# by a failed attempt is deleted and made again.
set -euo pipefail
# Readable folders and files: after the change of owner, the harness (as
# quarry) looks inside as "other". A service's umask (0027) would close them.
umask 022

die() { echo "snapshot.sh: $*" >&2; exit 1; }
# Progress goes to standard error: standard output is only the path.
note() { echo "snapshot.sh: $*" >&2; }

# The files belong to the agent's sub-UID, so quarry acts on them from its
# user namespace, where it has owner rights over its sub-UIDs. Outside it,
# the kernel refuses to snapshot or delete a subvolume quarry doesn't own.
as_owner() { podman unshare "$@"; }

if [ "${1:-}" = --delete ]; then
  snap=${2:?usage: snapshot.sh --delete SNAPSHOT}
  # A read-only subvolume can't be deleted by a regular user until it's
  # writable again.
  as_owner btrfs property set -ts "$snap" ro false
  as_owner btrfs subvolume delete "$snap"
  exit 0
fi

usage="usage: snapshot.sh REPO COMMIT QDATA [UID]"
repo=${1:?$usage}
commit=${2:?$usage}
qdata=${3:?$usage}
uid=${4:-10001}
case $uid in
  10001 | 10002 | 10003 | 10004) ;;
  *) die "UID must be 10001 to 10004, not $uid" ;;
esac

case $repo in
  *.tar)
    [ -f "$repo" ] || die "no archive $repo"
    [[ $commit =~ ^[0-9a-f]{64}$ ]] || die "an archive needs its full SHA-256, not $commit"
    gitdir=
    sha=$commit ;;
  *)
    gitdir=$(git -C "$repo" rev-parse --absolute-git-dir)
    sha=$(git --git-dir="$gitdir" rev-parse --verify --end-of-options "$commit^{commit}") ;;
esac
if [ "$uid" != 10001 ]; then
  # The slot's copy comes from slot 0's snapshot, made first if needed.
  base=$("$0" "$repo" "$sha" "$qdata")
  build=$qdata/build/$sha-u$uid
  snap=$qdata/snap/$sha-u$uid
  if [ -e "$snap" ]; then
    [ "$(btrfs property get -ts "$snap" ro 2>/dev/null)" = ro=true ] || die "$snap exists but isn't read-only"
    if [ "$(as_owner stat -c %u "$snap")" = "$uid" ] &&
      [ -z "$(as_owner find "$snap" ! -type l ! -perm -o+r -print -quit)" ]; then
      note "reused $snap"
      echo "$snap"
      exit 0
    fi
    note "remaking $snap: wrong owner or unreadable files"
    as_owner btrfs property set -ts "$snap" ro false
    as_owner btrfs subvolume delete "$snap" >/dev/null
  fi
  if [ -e "$build" ]; then as_owner btrfs subvolume delete "$build" >/dev/null; fi
  as_owner btrfs subvolume snapshot "$base" "$build" >/dev/null
  # -h changes links themselves, never what they point to.
  as_owner chown -R -h "$uid:$uid" "$build"
  as_owner btrfs subvolume snapshot -r "$build" "$snap" >/dev/null
  as_owner btrfs subvolume delete "$build" >/dev/null
  [ "$(btrfs property get -ts "$snap" ro 2>/dev/null)" = ro=true ] || die "$snap isn't read-only"
  note "made $snap for UID $uid"
  echo "$snap"
  exit 0
fi

build=$qdata/build/$sha
snap=$qdata/snap/$sha

if [ -e "$snap" ]; then
  [ "$(btrfs property get -ts "$snap" ro 2>/dev/null)" = ro=true ] || die "$snap exists but isn't read-only"
  # One made under a closed umask can't be fixed in place; make it again.
  if [ -z "$(as_owner find "$snap" ! -type l ! -perm -o+r -print -quit)" ]; then
    note "reused $snap"
    echo "$snap"
    exit 0
  fi
  note "remaking $snap: unreadable files"
  as_owner btrfs property set -ts "$snap" ro false
  as_owner btrfs subvolume delete "$snap" >/dev/null
fi
mkdir -p "$qdata/build" "$qdata/snap"
# A build folder can only be left from an attempt that failed part way.
if [ -e "$build" ]; then
  note "deleting $build, left by an attempt that failed"
  as_owner btrfs subvolume delete "$build" >/dev/null
fi

if [ -z "$gitdir" ]; then
  # Checked before anything is unpacked. quarry can't change the intake folder.
  got=$(sha256sum <"$repo" | cut -d' ' -f1)
  [ "$got" = "$sha" ] || die "$repo has SHA-256 $got, not $sha"
fi
btrfs subvolume create "$build" >/dev/null
if [ -z "$gitdir" ]; then
  from=$repo
  tar --extract --file "$repo" --directory "$build" --no-same-owner
else
  from="commit $sha"
  # Check out through a temporary index rather than git archive, which would
  # drop files marked export-ignore. Links and modes are kept.
  index=$(mktemp)
  trap 'rm -f "$index"' EXIT
  GIT_INDEX_FILE=$index git --git-dir="$gitdir" read-tree "$sha"
  GIT_INDEX_FILE=$index git --git-dir="$gitdir" --work-tree="$build" checkout-index --all
fi
chmod 755 "$build"
as_owner chown -R 10001:10001 "$build"
as_owner btrfs subvolume snapshot -r "$build" "$snap" >/dev/null
as_owner btrfs subvolume delete "$build" >/dev/null

[ "$(btrfs property get -ts "$snap" ro 2>/dev/null)" = ro=true ] || die "$snap isn't read-only"
note "made $snap from $from"
echo "$snap"
