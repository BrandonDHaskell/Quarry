#!/bin/bash
# Puts a tagged build of the harness, its scripts, the sandbox image and the
# polyfetch intake repo in the intake folder, which quarry can read but not
# change. Run as the maintainer, from the Quarry repo.
#
#   scripts/sandbox/stage-release.sh TAG POLYFETCH_REPO
#
# Builds the harness from TAG in a clean Git worktree (so local changes never
# reach quarry), then replaces /home/quarry-intake/release with the binary and
# the scripts from that tag, the image archive and its ID, and release.txt
# naming the tag and commit. It
# also pushes POLYFETCH_REPO's HEAD to a new intake repo,
# /home/quarry-intake/polyfetch.git.
set -euo pipefail

tag=${1:?usage: stage-release.sh TAG POLYFETCH_REPO}
polyfetch=${2:?usage: stage-release.sh TAG POLYFETCH_REPO}
cargo=${CARGO:-$HOME/.cargo/bin/cargo}
image=localhost/quarry-polyfetch:1
name=quarry-polyfetch-1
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
  --manifest-path "$work/src/harness/Cargo.toml"

rm -rf "$dest"
mkdir -p "$dest/images"
install -m 0750 "$work/target/release/harness" "$dest/harness"
for script in run-task.sh run-queue.sh prepare-task.sh lock.sh snapshot.sh load-image.sh verify.sh podman-fresh.sh after-run.sh; do
  install -m 0750 "$work/src/scripts/sandbox/$script" "$dest/$script"
done
podman save --quiet --format oci-archive --output "$dest/images/$name.tar" "$image"
podman image inspect --format '{{.Id}}' "$image" >"$dest/images/$name.id"
chmod 0640 "$dest/images/$name.tar" "$dest/images/$name.id"
{
  echo "tag $tag"
  echo "commit $commit"
  echo "built $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "harness sha256 $(sha256sum "$dest/harness" | cut -d' ' -f1)"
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
