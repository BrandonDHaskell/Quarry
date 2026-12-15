#!/bin/bash
# Loads a sandbox image that the maintainer saved in the intake folder, and
# checks that it is the same image. Run as quarry; prepare-task.sh and
# verify.sh call it.
#
#   load-image.sh NAME         one image, such as quarry-polyfetch-1
#   load-image.sh --missing    every image in the release that quarry lacks
#
# stage-release.sh writes images/NAME.tar and images/NAME.id beside it.
set -euo pipefail

name=${1:?usage: load-image.sh NAME, or load-image.sh --missing}
dir=$(dirname "$(readlink -f "$0")")
if [ "$name" = --missing ]; then
  for id_file in "$dir"/images/*.id; do
    if ! podman image exists "$(cat "$id_file")"; then "$0" "$(basename "$id_file" .id)"; fi
  done
  exit 0
fi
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
