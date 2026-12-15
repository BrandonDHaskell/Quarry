#!/bin/bash
# Puts a tagged build of Quarry, its scripts, the sandbox images and the
# polyfetch intake repo in the intake folder, which quarry can read but not
# change. Run as the maintainer, from the Quarry repo.
#
#   scripts/bedrock/stage-release.sh TAG POLYFETCH_REPO
#
# Builds Quarry from TAG in a clean Git worktree (so local changes never
# reach quarry), then replaces /home/quarry-intake/release with the binary and
# the scripts from that tag, each sandbox image's archive and ID, and release.txt
# naming the tag and commit. It
# also pushes POLYFETCH_REPO's HEAD to a new intake repo,
# /home/quarry-intake/polyfetch.git.
set -euo pipefail

tag=${1:?usage: stage-release.sh TAG POLYFETCH_REPO}
polyfetch=${2:?usage: stage-release.sh TAG POLYFETCH_REPO}
cargo=${CARGO:-$HOME/.cargo/bin/cargo}
images=(quarry-polyfetch:1 quarry-libreoffice:1)
intake=/home/quarry-intake
dest=$intake/release
cd "$(git rev-parse --show-toplevel)"

commit=$(git rev-parse --verify --end-of-options "refs/tags/$tag^{commit}") || {
  echo "no tag $tag in this repo" >&2
  exit 1
}

# New files and folders inherit the intake folder's group; the umask keeps
# them read-only for it.
umask 0027
work=$(mktemp -d)
cleanup() {
  git worktree remove --force "$work/src" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
git worktree add --quiet --detach "$work/src" "$commit"
CARGO_TARGET_DIR=$work/target "$cargo" build --quiet --release --locked \
  --manifest-path "$work/src/Cargo.toml" --package quarry

rm -rf "$dest"
mkdir -p "$dest/images"
install -m 0750 "$work/target/release/quarry" "$dest/quarry"
# The release folder is flat: the scripts find each other beside the binary.
for script in foreman/{run-task,run-queue,prepare-task,lock,after-run}.sh \
  pit/{snapshot,load-image,podman-fresh}.sh bedrock/verify.sh; do
  install -m 0750 "$work/src/scripts/$script" "$dest/$(basename "$script")"
done
for image in "${images[@]}"; do
  name=${image/:/-}
  podman save --quiet --format oci-archive --output "$dest/images/$name.tar" "localhost/$image"
  podman image inspect --format '{{.Id}}' "localhost/$image" >"$dest/images/$name.id"
  chmod 0640 "$dest/images/$name.tar" "$dest/images/$name.id"
done
{
  echo "tag $tag"
  echo "commit $commit"
  echo "built $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "quarry sha256 $(sha256sum "$dest/quarry" | cut -d' ' -f1)"
} >"$dest/release.txt"

# Made fresh each time. git init --shared would clear the folder's
# set-group-ID bit, so a plain init under the umask above.
repo=$intake/polyfetch.git
rm -rf "$repo"
git init --quiet --bare "$repo"
git -C "$polyfetch" push --quiet "$repo" +HEAD:refs/heads/main

wrong=$(find "$dest" "$repo" \( ! -group quarry-intake -o -perm /g+w,o+rwx \) -printf '%M %g %p\n')
if [ -n "$wrong" ]; then
  echo "quarry can't read these, or could change them:" >&2
  echo "$wrong" >&2
  exit 1
fi

cat "$dest/release.txt"
echo "polyfetch main: $(git --git-dir="$repo" rev-parse main)"
