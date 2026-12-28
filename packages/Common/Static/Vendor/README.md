# Vendored browser assets

Third-party browser assets that server-rendered OneUptime pages used to pull
from a public CDN. They live here, in the repo, because a self-hosted install
is not guaranteed to have outbound internet access - and when it does not, a
CDN `<script>` does not degrade, it hangs. See
https://github.com/OneUptime/oneuptime/issues/2570.

CodeQL's advanced setup skips this directory (the `paths-ignore` of
`.github/codeql/codeql-config.yml`) because it holds third-party builds: an
alert in one is fixed by upgrading the file, not by editing it here. So every
file here is listed under Contents with its source - `Tests/Ops/CodeQlWorkflow.test.js`
fails otherwise - and OneUptime's own files belong elsewhere.

Every service mounts this directory read-only at `/oneuptime-assets` (see
`packages/Common/Server/Utils/VendorAssets.ts`). Reference the files from a view by that
absolute path, never by a CDN URL -
`packages/Common/Tests/Server/Utils/OfflineAssetHygiene.test.ts` fails the build on a CDN
URL in any template under `packages/Common/Views`, `packages/App/FeatureSet/*/{Views,views}`
or `rust/crates/ou-home/templates`.

## Contents

| Path                                                | Source                                                                                                                                                                                                                  |
| --------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tailwind/tailwind-3.4.5.js`                        | Tailwind Play CDN build 3.4.5                                                                                                                                                                                           |
| `highlight/`                                        | highlight.js 11.11.1, from cdnjs                                                                                                                                                                                        |
| `fonts/InterVariable.woff2`                         | Inter variable font (rsms/inter), the only copy in the tree: the source of `fonts/inter/`                                                                                                                               |
| `fonts/inter/`                                      | Inter split by script, written from `fonts/InterVariable.woff2` by `Scripts/Fonts/subset-inter.py`                                                                                                                      |
| `fonts/vazirmatn/vazirmatn-arabic.84a382e46c.woff2` | Vazirmatn variable font (Google Fonts v16), Arabic subset (`vazirmatn-arabic-wght-normal.woff2` of `@fontsource-variable/vazirmatn` 5.3.0, SIL Open Font License 1.1), named for its content: the only copy in the tree |

Every page draws Inter from `fonts/inter/`, never from `InterVariable.woff2`
itself (#12399). `Scripts/Fonts/subset-inter.py` splits the font as Google
Fonts splits it - latin, latin-ext, cyrillic, cyrillic-ext, greek, greek-ext,
vietnamese - plus `symbols`, every other character it draws but its private
use area. latin also holds the few other characters OneUptime's English
pages write (arrows, the keys its shortcuts name, comparisons, a check mark,
the Greek mu and sigma). Each subset keeps both axes and every OpenType
feature and is named for its content (`inter-<subset>.<hash>.woff2`, kept a
year, immutable). The script also writes the two partials every page
includes, `Views/Partials/InterFontFaces.ejs` (one `@font-face` per subset,
with the characters it draws as its `unicode-range`) and
`Views/Partials/InterFontPreload.ejs` (the preload of latin). A page that
draws only English downloads latin alone, under a third of the font, and
every part of the product - the frontends, the docs, the API reference, the
server's own pages - names the same files at `/oneuptime-assets`, so a
browser downloads each once. Run the script again when
`InterVariable.woff2` changes; its own header says how.

Vazirmatn draws the Arabic and Persian letters Inter does not have: every page
declares it as a second `Inter` face with an Arabic `unicode-range`, so a font
list that names Inter draws Arabic script in it, and only a page that shows an
Arabic letter downloads it (46 KB). Copyright 2015 The Vazirmatn Project Authors
(https://github.com/rastikerdar/vazirmatn), under the SIL Open Font License 1.1
(https://openfontlicense.org); the file carries that notice and the licence's
address in its own name table, as Inter's does. Every page includes the one
`@font-face` in `Views/Partials/ArabicScriptFontFace.ejs`, after Inter's, and
it names the one file, at `/oneuptime-assets` on every host (#12653): a reader
who goes from a status page to the sign-in page to the Dashboard downloads it
once. The file is named for the first ten hex digits of its SHA-256 and kept a
year, immutable, so a new Vazirmatn goes in `fonts/vazirmatn/` under its own
name, and both the partial and Contents above name it;
`ArabicScriptFont.test.ts` checks all three.

The Tailwind file is the **only** copy in the tree. The five frontends used to
commit one each; `packages/Common/UI/esbuild-config.js` now copies this one into each
`public/assets/js/` at build time, next to where it already copies Monaco, and
the built copies are gitignored. Their `index.ejs` still loads it from their own
prefix (`/dashboard/assets/js/...`) rather than through `/oneuptime-assets` - the
URLs did not change, only where the bytes come from.

Renaming it means editing five `index.ejs` files to match, so the version stays
in the filename and `TAILWIND_FILENAME` in the esbuild config.

OneUptime's own logo and icons are not here either - they are not third-party.
They live in `../Brand` and are mounted at `/oneuptime-assets/brand`; see that
directory's README.

Mermaid is not vendored here, and its own prebuilt bundles in
`node_modules/mermaid/dist` are not served either: each of them embeds its own
copies of mermaid's dependencies (katex among them), which npm's overrides do
not reach. Instead `VendorAssets.ts` serves
`/oneuptime-assets/mermaid/mermaid.mjs` and its content-hashed chunks from
`packages/Common/build/mermaid-browser`: a build of mermaid's ES module source,
made with the frontends' esbuild settings by
`packages/Common/Scripts/build-mermaid-browser.js`, which the App and Home
images run right after Common is copied in (`packages/Common/UI/esbuild-mermaid.js`
has the details). Upgrading mermaid or katex in `packages/Common/package.json`
is all it takes to keep it current. To draw diagrams from a server run outside
Docker, run that script once; without it, the docs and the blog show each
diagram as its source under "This diagram could not be drawn." and log one
console error.

## Refreshing highlight.js

`highlight/languages` holds exactly the grammars the views ask for; the core
bundle already carries the rest of the common set. Adding a language to a view's
`langMap` means adding the matching file here, or that language silently stops
highlighting offline.

```bash
BASE="https://cdnjs.cloudflare.com/ajax/libs/highlight.js/11.11.1"
DEST="packages/Common/Server/Static/Vendor/highlight"

curl -sSfL "$BASE/highlight.min.js" -o "$DEST/highlight.min.js"

for style in vs2015 github-dark; do
  curl -sSfL "$BASE/styles/$style.min.css" -o "$DEST/styles/$style.min.css"
done

for language in $(ls "$DEST/languages" | sed 's/\.min\.js$//'); do
  curl -sSfL "$BASE/languages/$language.min.js" -o "$DEST/languages/$language.min.js"
done
```

Note that `hcl`/`terraform` is deliberately absent: highlight.js has never
shipped that grammar, so the request 404'd against the CDN too.
