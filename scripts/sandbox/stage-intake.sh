#!/bin/bash
# Puts what quarry needs for Stage 2 verification in the intake folder, which
# quarry can read but not change. Run as the maintainer, from the Quarry repo,
# after building the harness and the image.
#
#   scripts/sandbox/stage-intake.sh POLYFETCH_REPO
#
# Copies the harness, the sandbox scripts and the image (with its ID) to
# /home/quarry-intake/stage2, and pushes POLYFETCH_REPO's HEAD to a new intake
# repo, /home/quarry-intake/polyfetch.git, replacing the old one.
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

# Made fresh each time. New folders inherit the intake folder's set-group-ID
# bit, so everything gets group quarry-intake, and the umask keeps it
# read-only for the group. (git init --shared would clear that bit.)
repo=$intake/polyfetch.git
rm -rf "$repo"
(
  umask 0027
  git init --quiet --bare "$repo"
  git -C "$polyfetch" push --quiet "$repo" +HEAD:refs/heads/main
)
wrong=$(find "$repo" \( ! -group quarry-intake -o -perm /g+w,o+rwx \) -printf '%M %g %p\n')
if [ -n "$wrong" ]; then
  echo "quarry can't read these, or could change them:" >&2
  echo "$wrong" >&2
  exit 1
fi

ls -l "$dest"
echo "polyfetch main: $(git --git-dir="$repo" rev-parse main)"
