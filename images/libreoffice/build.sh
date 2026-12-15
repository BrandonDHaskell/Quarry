#!/usr/bin/env bash
# Configures and builds LibreOffice in a container with the sandbox's
# restrictions (Stage 5). Run it as yourself, on LibreOffice's own code only:
# never on anything an agent changed.
#
#   images/libreoffice/build.sh DIR configure     settings from autogen.input
#   images/libreoffice/build.sh DIR list          the archives still to fetch
#   images/libreoffice/build.sh DIR fetch         fetch them; the only step with a network
#   images/libreoffice/build.sh DIR make TARGET...
#
# DIR holds src/ (the source, without Git history) and tarballs/. The source
# appears at /w, the path agents see, because the build records it.
# LO_CPUS (default 16) and LO_MEMORY (default 32g) set the limits.
set -euo pipefail

usage() { sed -n '6,9s/^# *//p' "$0" >&2; exit 2; }
[ $# -ge 2 ] || usage
dir=$(readlink -e "$1") || { echo "build.sh: no folder $1" >&2; exit 1; }
step=$2
shift 2
here=$(dirname "$(readlink -f "$0")")
image=localhost/quarry-libreoffice:1
cpus=${LO_CPUS:-16}
memory=${LO_MEMORY:-32g}
if [ ! -d "$dir/src" ] || [ ! -d "$dir/tarballs" ]; then
  echo "build.sh: $dir needs src/ and tarballs/" >&2
  exit 1
fi

# Runs a command in the container. $1 is the network, $2 how tarballs/ is
# mounted. Your account appears inside as the agent's user, 10001.
contained() {
  local network=$1 tarballs=$2
  shift 2
  podman run --rm --init --pull=never --network="$network" \
    --userns=keep-id:uid=10001,gid=10001 --user=10001:10001 --passwd=false \
    --cap-drop=ALL --security-opt=no-new-privileges \
    --read-only --read-only-tmpfs=false --hostname=sandbox \
    --pids-limit=8192 --memory="$memory" --memory-swap="$memory" --cpus="$cpus" \
    --tmpfs=/tmp:rw,nosuid,nodev,size=4g,mode=1777 \
    --tmpfs=/home/agent:rw,nosuid,nodev,size=1g,mode=0700,U \
    --unsetenv-all --env=HOME=/home/agent --env=TMPDIR=/tmp \
    --env=PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin \
    --env=LANG=C.UTF-8 --env=LC_ALL=C.UTF-8 --env=TZ=UTC \
    --volume="$dir/src:/w" --volume="$dir/tarballs:/tarballs:$tarballs" \
    --workdir=/w "$image" "$@"
}

case $step in
  configure)
    { cat "$here/autogen.input"
      echo "--with-external-tar=/tarballs"
      echo "--with-parallelism=$cpus"; } >"$dir/src/autogen.input"
    # Without Git history LibreOffice expects a release's version file.
    version=$(sed -n 's/^AC_INIT(\[LibreOffice\],\[\([0-9a-z.]*\).*/\1/p' "$dir/src/configure.ac")
    [ -n "$version" ] || { echo "build.sh: no version in configure.ac" >&2; exit 1; }
    echo "lo_sources_ver=$version" >"$dir/src/sources.ver"
    contained none ro ./autogen.sh
    ;;
  list) contained none ro make -n download ;;
  fetch) contained pasta rw make download ;;
  make)
    [ $# -ge 1 ] || usage
    # Everything is fetched already, and this step has no network.
    contained none ro make DO_FETCH_TARBALLS= "$@"
    ;;
  *) usage ;;
esac
