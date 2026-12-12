#!/bin/bash
# Loads a sandbox image that the maintainer saved in the intake folder, and
# checks that it is the same image. Run as quarry, in a full session
# (sudo machinectl shell quarry@).
#
#   load-image.sh [NAME]    default NAME: quarry-polyfetch-1
#
# stage-intake.sh writes NAME.tar and NAME.id next to this script.
set -euo pipefail

name=${1:-quarry-polyfetch-1}
dir=$(dirname "$(readlink -f "$0")")
archive=$dir/$name.tar
want=$(cat "$dir/$name.id")

loaded=$(podman load --quiet --input "$archive")
echo "$loaded"
ref=${loaded#Loaded image: }
got=$(podman image inspect --format '{{.Id}}' "$ref")
if [ "$got" != "$want" ]; then
  echo "load-image.sh: image ID $got differs from the maintainer's $want" >&2
  exit 1
fi
echo "image ID matches: $got"
