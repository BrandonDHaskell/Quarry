#!/bin/bash
# Puts what quarry needs for Stage 2 verification in the intake folder, which
# quarry can read but not change. Run as the maintainer, from the Quarry repo,
# after building the harness and the image.
#
#   scripts/sandbox/stage-intake.sh POLYFETCH_REPO
#
# Copies the harness, the sandbox scripts and the image (with its ID) to
# /home/quarry-intake/stage2, and pushes POLYFETCH_REPO's HEAD to the intake
# repo /home/quarry-intake/polyfetch.git, creating it if needed.
set -euo pipefail

polyfetch=${1:?usage: stage-intake.sh POLYFETCH_REPO}
image=localhost/quarry-polyfetch:1
name=quarry-polyfetch-1
intake=/home/quarry-intake
dest=$intake/stage2
cd "$(git rev-parse --show-toplevel)"

[ -x harness/target/release/harness ] || {
  echo "build the harness first: cargo build --release --locked" >&2
  exit 1
}

# The intake folder is set-group-ID, so new files get group quarry-intake.
install -d -m 2750 "$dest"
install -m 0750 harness/target/release/harness "$dest/harness"
install -m 0750 scripts/sandbox/verify.sh scripts/sandbox/snapshot.sh \
  scripts/sandbox/load-image.sh "$dest/"

rm -f "$dest/$name.tar"
podman save --quiet --format oci-archive --output "$dest/$name.tar" "$image"
chmod 0640 "$dest/$name.tar"
podman image inspect --format '{{.Id}}' "$image" > "$dest/$name.id"
chmod 0640 "$dest/$name.id"

if [ ! -d "$intake/polyfetch.git" ]; then
  git init --quiet --bare --shared=0640 "$intake/polyfetch.git"
fi
git -C "$polyfetch" push --quiet "$intake/polyfetch.git" +HEAD:refs/heads/main

ls -l "$dest"
echo "polyfetch main: $(git --git-dir="$intake/polyfetch.git" rev-parse main)"
