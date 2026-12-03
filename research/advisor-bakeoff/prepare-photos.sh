#!/usr/bin/env bash
# Builds the bake-off photo set (37 photos, <= 1600 px long side) in
# $BAKEOFF_DATA/photos (default ~/advisor-bakeoff-data), outside the repo.
#
# Sources, all freely licensed:
# - Flickr CC photos from scripts/fetch-calibration-photos.sh (1024 px, the
#   largest size Flickr serves without an API key), credited in its MANIFEST;
# - the Pexels originals of the welcome-tour photos (src/assets/onboarding,
#   CREDITS.md), fetched at 1600 px, plus the same three degraded copies the
#   tour uses (blur, under-exposure, motion blur) and the eyes-closed crop,
#   remade from the originals at this size.
# Writes $BAKEOFF_DATA/photos/MANIFEST.tsv (file, licence, author, source).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$here/../.."
data="${BAKEOFF_DATA:-$HOME/advisor-bakeoff-data}"
src="$data/photos-src"
out="$data/photos"
mkdir -p "$src/flickr" "$src/pexels" "$out"
ua="Mozilla/5.0"

bash "$repo/scripts/fetch-calibration-photos.sh" "$src/flickr" >/dev/null

# name:pexels-id:photographer
pexels="family-kiss:33980309:Andressa Chagas
too-dark-orig:5416635:Arina Krasnikova
family-floor:6338442:Arina Krasnikova
family-blurry-orig:6338498:Arina Krasnikova
wedding:39267906:Uday Ahir
pregnancy:32592246:Book Hut
pumpkin-a:14086496:Chris Shafer
pumpkin-b:14086497:Chris Shafer
beach-sunset:15164846:Devyn Breslin
golden-field:30660763:Dmitry Rodionov
dish:9001223:Elizabeth Zernetska
table:39238777:Jessika Arraes
road:39103195:Lorenzo Castellino
horse:38132851:Maddy Freddie
forest:35596893:mehmetakifarts"
while IFS=: read -r name id author; do
  f="$src/pexels/$name.jpg"
  [ -s "$f" ] || curl -fsL -A "$ua" -o "$f" "https://images.pexels.com/photos/$id/pexels-photo-$id.jpeg?auto=compress&cs=tinysrgb&w=1600"
done <<< "$pexels"

# Eyes-closed crop of family-floor's original (as the tour's eyes-closed.webp).
if [ ! -s "$src/pexels/eyes-closed.jpg" ]; then
  big="$src/pexels/.family-floor-large.jpg"
  curl -fsL -A "$ua" -o "$big" "https://images.pexels.com/photos/6338442/pexels-photo-6338442.jpeg?auto=compress&cs=tinysrgb&w=4000"
  magick "$big" -crop 1192x1590+1083+91 +repage -resize 1200x1600 -quality 92 "$src/pexels/eyes-closed.jpg"
  rm -f "$big"
fi
# Deliberately degraded copies (the tour's family-blurry, too-dark, pumpkin-blurry).
[ -s "$src/pexels/family-blurry.jpg" ] || magick "$src/pexels/family-blurry-orig.jpg" -blur 0x9 -quality 92 "$src/pexels/family-blurry.jpg"
[ -s "$src/pexels/too-dark.jpg" ] || magick "$src/pexels/too-dark-orig.jpg" -evaluate multiply 0.21 -quality 92 "$src/pexels/too-dark.jpg"
[ -s "$src/pexels/pumpkin-blurry.jpg" ] || magick "$src/pexels/pumpkin-b.jpg" -motion-blur 0x28+20 -quality 92 "$src/pexels/pumpkin-blurry.jpg"

flickr_pick="wedding-reception-portrait wedding-dance wedding-dance-floor wedding-father-daughter-dance
wedding-bride-buffet event-dancing wedding-party-group event-three-generations event-candid-portrait
wedding-family-group wedding-yk portrait-bokeh-56mm-a portrait-bokeh-56mm-b portrait-hard-to-focus
portrait-self-bokeh detail-wedding-rings-a detail-pouring-drink landscape-mountains-trees
landscape-snow-highkey event-speech"
pexels_pick="family-kiss family-floor eyes-closed family-blurry too-dark wedding pregnancy pumpkin-a
pumpkin-b pumpkin-blurry beach-sunset golden-field dish table road horse forest"

manifest="$out/MANIFEST.tsv"
printf 'file\tlicense\tauthor\tsource\tnote\n' > "$manifest"
for n in $flickr_pick; do
  magick "$src/flickr/$n.jpg" -auto-orient -resize '1600x1600>' -quality 92 "$out/$n.jpg"
  line=$(grep -P "^$n\.jpg\t" "$src/flickr/MANIFEST.tsv" 2>/dev/null || awk -F'\t' -v f="$n.jpg" '$1==f' "$src/flickr/MANIFEST.tsv")
  printf '%s\t\n' "$line" >> "$manifest"
done
for n in $pexels_pick; do
  magick "$src/pexels/$n.jpg" -auto-orient -resize '1600x1600>' -quality 92 "$out/$n.jpg"
  case "$n" in
    eyes-closed) base=family-floor note="crop of the original" ;;
    family-blurry) base=family-blurry-orig note="deliberately blurred copy" ;;
    too-dark) base=too-dark-orig note="deliberately under-exposed copy" ;;
    pumpkin-blurry) base=pumpkin-b note="deliberately motion-blurred copy" ;;
    *) base=$n note="" ;;
  esac
  row=$(printf '%s\n' "$pexels" | awk -F: -v b="$base" '$1==b')
  id=$(echo "$row" | cut -d: -f2); author=$(echo "$row" | cut -d: -f3)
  printf '%s.jpg\tPexels licence\t%s\thttps://www.pexels.com/photo/%s/\t%s\n' "$n" "$author" "$id" "$note" >> "$manifest"
done
echo "$(ls "$out"/*.jpg | wc -l | tr -d ' ') photos in $out (attribution: $manifest)"
