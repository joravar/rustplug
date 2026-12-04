#!/usr/bin/env bash
# Publishes the website (site/) with the browser build of RustPlug under app/ to the gh-pages branch, which GitHub
# Pages serves at https://joravar.github.io/rustplug/.
#
#   tools/publish-site.sh            (in WSL, from the repository root, after tools/release.sh)
#   tools/publish-site.sh --dry-run  (assemble into target/site only)
#
# The app comes from dist/ as tools/release.sh left it (trunk, --features bundled-firmware --public-url ./).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/target/site"
cd "$ROOT"

[ -f dist/index.html ] || { echo "dist/ is empty: run tools/release.sh first" >&2; exit 1; }

rm -rf "$OUT"
mkdir -p "$OUT"
cp -r site/. "$OUT/"
mkdir -p "$OUT/app"
cp -r dist/. "$OUT/app/"
touch "$OUT/.nojekyll"
echo "Assembled $OUT"

[ "${1:-}" = "--dry-run" ] && exit 0

WT="$(mktemp -d)"
trap 'git worktree remove --force "$WT" 2>/dev/null || true' EXIT
if git ls-remote --exit-code --heads origin gh-pages >/dev/null; then
  git fetch -q origin gh-pages
  git worktree add -q -B gh-pages "$WT" origin/gh-pages
else
  git worktree add -q --detach "$WT"
  git -C "$WT" checkout -q --orphan gh-pages
fi
find "$WT" -mindepth 1 -maxdepth 1 ! -name .git -exec rm -rf {} +
cp -r "$OUT/." "$WT/"
git -C "$WT" add -A
if git -C "$WT" diff --cached --quiet; then
  echo "Site unchanged"
else
  git -C "$WT" commit -q -m "Site from $(git rev-parse --short HEAD)"
  git -C "$WT" push -q origin gh-pages
  echo "Published gh-pages"
fi
