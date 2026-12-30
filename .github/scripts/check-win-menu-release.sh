#!/usr/bin/env bash
# emu198x-ui hands emu198x-win-menu a muda menu and a winit window, so both
# crates must use the same copy of each library. In this workspace they always
# do. On crates.io, emu198x-ui gets the last emu198x-win-menu published, and a
# dependency update doesn't publish a new one.
#
# This resolves that published crate with the libraries the workspace asks for,
# and fails if Cargo can't, or if it needs two versions of one.
set -euo pipefail

crate=emu198x-win-menu
package=$(cargo metadata --no-deps --format-version 1 |
  jq --arg crate "$crate" '.packages[] | select(.name == $crate)')
version=$(jq -r .version <<<"$package")

# The newest published version that Cargo would take in place of this one.
index=$(curl -fsS --retry 3 "https://index.crates.io/${crate:0:2}/${crate:2:2}/$crate")
published=$(jq -rs --arg version "$version" '
  def line: split(".") | if .[0] == "0" then .[0:2] else .[0:1] end;
  map(select(.yanked | not) | .vers | select(contains("-") | not))
  | map(select(line == ($version | line)))
  | max_by(split(".") | map(tonumber)) // empty' <<<"$index")
if [ -z "$published" ]; then
  echo "$crate $version starts a new release line, so nothing published can clash."
  exit 0
fi

fail() {
  cat <<EOF
::error::$crate $published, on crates.io, does not fit the $1 this workspace asks for.
The next emu198x-ui release would fail, or its Windows menu would not build.
In this pull request, give $crate a version on a new release line (0.46.x to
0.47.0), add it to that crate's changelog, and raise the version emu198x-ui
asks for. Merging publishes it.
EOF
  exit 1
}

trial=$(mktemp -d)
trap 'rm -rf "$trial"' EXIT
mkdir "$trial/src"
touch "$trial/src/lib.rs"
{
  printf '[package]\nname = "trial"\nversion = "0.0.0"\nedition = "2024"\n\n[dependencies]\n'
  printf '%s = "=%s"\n' "$crate" "$published"
  jq -r '.dependencies[] | select(.kind == null)
    | "\(.name) = { version = \"\(.req)\", default-features = false }"' <<<"$package"
} >"$trial/Cargo.toml"

libraries=$(jq -r '[.dependencies[] | select(.kind == null) | .name] | join(" ")' <<<"$package")
cargo generate-lockfile --manifest-path "$trial/Cargo.toml" || fail "$libraries"
for library in $libraries; do
  count=$(grep -c "^name = \"$library\"\$" "$trial/Cargo.lock")
  [ "$count" = 1 ] || fail "$library"
done
echo "$crate $published fits this workspace: $libraries."
