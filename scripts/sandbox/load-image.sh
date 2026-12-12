#!/bin/bash
# Loads a sandbox image that the maintainer saved in the intake folder, and
# checks that it is the same image. Run as quarry; run-task.sh calls it when
# quarry lacks the image.
#
#   load-image.sh [NAME]    default NAME: quarry-polyfetch-1
#
# stage-release.sh writes images/NAME.tar and images/NAME.id beside it.
set -euo pipefail

name=${1:-quarry-polyfetch-1}
dir=$(dirname "$(readlink -f "$0")")
archive=$dir/images/$name.tar
want=$(cat "$dir/images/$name.id")

loaded=$(podman load --quiet --input "$archive")
echo "$loaded"
ref=${loaded#Loaded image: }
got=$(podman image inspect --format '{{.Id}}' "$ref")
if [ "$got" != "$want" ]; then
  echo "load-image.sh: image ID $got differs from the maintainer's $want" >&2
  exit 1
fi
echo "image ID matches: $got"
