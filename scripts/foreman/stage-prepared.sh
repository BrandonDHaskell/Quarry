#!/bin/bash
# Packs a source folder with its finished build into the intake folder, so
# tasks can start from it without a full build. Run as the maintainer.
#
#   scripts/foreman/stage-prepared.sh FOLDER NAME COMMIT
#
# FOLDER holds the source and its build, without Git history: an agent could
# find the real fix in it. COMMIT is the project's commit it was built from,
# kept for the record. Writes NAME.tar, NAME.id (the archive's SHA-256) and
# NAME.txt to /home/quarry-intake/prepared, and prints what a task needs to
# use it. Packing the same folder again gives the same SHA-256.
#
# QUARRY_INTAKE names another intake folder, for tests.
set -euo pipefail

usage="usage: stage-prepared.sh FOLDER NAME COMMIT"
from=${1:?$usage}
name=${2:?$usage}
commit=${3:?$usage}
[ $# = 3 ] || { echo "$usage" >&2; exit 1; }
intake=${QUARRY_INTAKE:-/home/quarry-intake}
dest=$intake/prepared

die() { echo "stage-prepared.sh: $*" >&2; exit 1; }
[[ $name =~ ^[a-z0-9][a-z0-9-]*$ ]] || die "NAME must be lowercase letters, digits and '-'"
case $name in quarry*) die "Quarry is never a target of its own agents" ;; esac
[[ $commit =~ ^[0-9a-f]{40}([0-9a-f]{24})?$ ]] || die "COMMIT must be a full commit ID"
[ -d "$from" ] || die "no folder $from"
[ -d "$intake" ] || die "no intake folder $intake"
history=$(find "$from" -name .git -print -quit)
[ -z "$history" ] || die "$history holds Git history; leave it out of the folder"

# New files inherit the intake folder's group; the umask keeps them read-only
# for it.
umask 0027
mkdir -p "$dest"
work=$(mktemp -d "$dest/.$name.XXXXXX")
trap 'rm -rf "$work"' EXIT

# posix keeps fractions of a second in file times: without them make would
# build everything again. The other options leave out what differs between two
# packings of the same folder.
tar --create --file "$work/$name.tar" --directory "$from" \
  --format=posix --pax-option='exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime' \
  --sort=name --owner=0 --group=0 --numeric-owner --mode=u+rw,go+rX,go-w .
id=$(sha256sum <"$work/$name.tar" | cut -d' ' -f1)
echo "$id" >"$work/$name.id"
{
  echo "commit $commit"
  echo "sha256 $id"
  echo "packed $(date -u +%Y-%m-%dT%H:%M:%SZ)"
} >"$work/$name.txt"

wrong=$(find "$work" -type f \( ! -group "$(stat -c %G "$intake")" -o -perm /g+w,o+rwx \) -printf '%M %g %p\n')
[ -z "$wrong" ] || die "quarry can't read these, or could change them: $wrong"
# The archive goes first, so an ID is never ahead of its archive for long;
# snapshot.sh checks the two against each other.
for suffix in tar id txt; do mv -f "$work/$name.$suffix" "$dest/$name.$suffix"; done

cat "$dest/$name.txt"
echo "a task's source file:     $dest/$name.tar $id"
echo "source in its task.json:  QDATA/snap/$id"
