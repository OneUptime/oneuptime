# Publishing the Crossplane provider

Every release publishes `provider-oneuptime:v<version>` to two registries, in
`publish-crossplane-provider` (`.github/workflows/release.yml`):

- `ghcr.io/oneuptime/provider-oneuptime`, the package the docs install;
- `docker.io/oneuptime/provider-oneuptime`, the same package on Docker Hub.

Both hold the same bytes, signed keyless with cosign, and a version is never
pushed twice (`publish-package.sh` explains why).

Crossplane users also look for providers on the
[Upbound Marketplace](https://marketplace.upbound.io), which lists only
packages on Upbound's own registry (#6618). So the release has a third job,
`publish-crossplane-provider-to-upbound`, that copies GHCR's package, by its
digest, to `xpkg.upbound.io/oneuptime/provider-oneuptime`, adds OneUptime's
icon to the copy ([The listing's icon](#the-listings-icon)), and signs it.
It runs once `publish-crossplane-provider` has succeeded, and nothing waits for
it, so it never holds a release back.

Until a maintainer has done the setup below, the job is skipped with the notice
"Upbound Marketplace skipped", naming the secrets that are not set.

## Before you set it up

Pushing to `xpkg.upbound.io` needs an Upbound organization and a robot account.
Upbound's docs name no cost for a public repository, but in November 2026
Upbound's pricing page listed no free plan; the cheapest was Standard, from
$1,000 a month. Check what the organization costs before you create it. If it
needs a paid plan, leave the secrets unset: the release keeps publishing to
GHCR and Docker Hub, and the docs keep installing from GHCR.

## One-time setup (a maintainer)

1. Create the Upbound organization `oneuptime` at
   [accounts.upbound.io](https://accounts.upbound.io). The job pushes to
   `xpkg.upbound.io/oneuptime/provider-oneuptime`. If the organization gets
   another name, change the `--repository` of the job's last step in
   `release.yml` and `UPBOUND` in `Tests/Ops/CrossplanePackagePublishOnce.test.js`.
2. With the `up` CLI, v0.39.0 or later, signed in to that organization, create
   the repository with its Marketplace listing page turned on. Repositories are
   public by default, and the Marketplace lists only versions with semver tags
   (ours are `v<major>.<minor>.<patch>`):

   ```bash
   up repository create provider-oneuptime --publish
   ```

3. In the organization's settings, open **Teams**, create a team (for example
   `crossplane-provider-release`), and give it write permission on the
   repository:

   ```bash
   up repository permission grant crossplane-provider-release provider-oneuptime write
   ```

4. Create a robot at `https://accounts.upbound.io/o/oneuptime/robots`. Copy its
   access ID and its token: the token is shown only once. Add the robot to the
   team:

   ```bash
   up robot team join crossplane-provider-release <robot name>
   ```

   A personal API token does not work: `xpkg.upbound.io` answers it with 401.
5. Set the two repository secrets the job reads. Each command asks for the
   value, so it stays out of your shell history:

   ```bash
   gh secret set UPBOUND_ROBOT_ACCESS_ID --repo OneUptime/oneuptime
   gh secret set UPBOUND_ROBOT_TOKEN --repo OneUptime/oneuptime
   ```

6. Put the latest release on the Marketplace now, rather than waiting for the
   next one: re-run the job **Publish the Crossplane provider to the Upbound
   Marketplace** in the latest release run (on GitHub, open the run, then the
   job, then **Re-run this job**). It copies the version GHCR has and reads
   none of the run's artifacts, so it works after they expire (GitHub re-runs
   a run for 30 days). Nothing runs after it, so a re-run changes nothing else.

## The listing's icon

The Marketplace does not show the icon a package names
(`meta.crossplane.io/iconURI` in `StaticFiles/package/crossplane.yaml`), and a
repository's settings on Upbound have no icon to upload. It shows the icon of a
version's package extensions: files appended to the package after it is
pushed, as Upbound's
[Creating and Pushing Packages](https://docs.upbound.io/manuals/marketplace/packages/)
describes.

- The icon is `Scripts/CrossplaneProvider/extensions/icons/icon.svg`, a copy of
  OneUptime's square mark,
  `packages/Common/Server/Static/Brand/favicons/oneuptime-up-v1.svg`.
  `Tests/Ops/CrossplanePackagePublishOnce.test.js` holds the two to the same
  bytes, so a rebrand changes both. Every file in `extensions/` is appended to
  every version, so the test also holds the folder to the icon alone.
- The job runs `publish-package.sh --extensions ./Scripts/CrossplaneProvider/extensions`.
  Once GHCR's package is copied, `up xpkg append` writes a new index under the
  tag: GHCR's index with one more manifest, annotated
  `io.crossplane.xpkg: xpkg-extensions`, whose layer (annotated `icons`) holds
  the icon. The manifest of each platform stays GHCR's, which the script checks
  before it signs. So on Upbound the tag names an index of its own, around the
  same per-platform digests GHCR has.
- The index with the icon is new, so no signature names it: the job signs it
  after the append, and nothing else. `cosign sign --recursive` also signs each
  manifest in it.
- Extensions belong to a version, so every release appends them to its own
  copy. A version that has them is never given them again, and never copied
  over (#11506). A copy without them, left by a run that failed after the copy,
  gets them when the job is re-run. A published version keeps its icon, so a
  new icon shows from the next release on. Versions published before this, such
  as v18.2.0, keep the placeholder.
- GHCR and Docker Hub get no extensions: the docs install GHCR's package, the
  bytes the end-to-end test ran.
- `up` is Upbound's CLI, pinned by version and digest in
  `.github/actions/setup-upbound-cli`. Upbound's page names the command
  `up alpha xpkg append`, which up v0.56.0 no longer has: it is
  `up xpkg append`, deprecated with the rest of `up xpkg`. Nothing else appends
  extensions (the crossplane CLI has no such command), so before you move the
  pin, check that the new version still has `up xpkg append --help`.

## Check that it worked

After each release:

- The job's log ends with `Signed xpkg.upbound.io/oneuptime/provider-oneuptime:v<version>`,
  and before that says the version holds GHCR's manifest for each platform and
  the package extensions.
- Upbound marks the version ACCEPTED in the repository. A REJECTED version says
  why on its status badge.
- The listing at
  `https://marketplace.upbound.io/providers/oneuptime/provider-oneuptime/`
  shows the version, with OneUptime's icon rather than the placeholder.
- Upbound's copy holds GHCR's manifest for each platform. These print the same
  line for both registries; the index digests differ, since Upbound's index
  also holds the icon:

  ```bash
  for registry in ghcr.io xpkg.upbound.io; do
    docker buildx imagetools inspect "$registry/oneuptime/provider-oneuptime:v<version>" --format '{{json .Manifest}}' \
      | jq -cS '[.manifests[] | select(.platform) | {(.platform.architecture): .digest}] | add'
  done
  ```

- Upbound's index is signed. Upbound's registry has no referrers API, so cosign
  keeps the signature under the tag `sha256-<the index digest's hex>`, an index
  that lists a `application/vnd.dev.sigstore.bundle.v0.3+json` artifact. The tag
  is there, and the signature verifies:

  ```bash
  digest=$(docker buildx imagetools inspect xpkg.upbound.io/oneuptime/provider-oneuptime:v<version> --format '{{json .Manifest}}' | jq -r .digest)
  docker buildx imagetools inspect --raw "xpkg.upbound.io/oneuptime/provider-oneuptime:sha256-${digest#sha256:}"
  cosign verify "xpkg.upbound.io/oneuptime/provider-oneuptime@${digest}" \
    --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com
  ```

The docs' **Install the provider** section names the copy on Upbound and links
the listing, in all 17 languages
(`packages/App/FeatureSet/Docs/Content/<lang>/crossplane/index.md`;
`CrossplaneDocsTranslations.test.ts` checks every translation against English).
GHCR stays the package the docs install. `CrossplaneDocsFacts.test.ts` holds the
pages to the repositories the release publishes to, and the listing they link to
the repository the Upbound job copies to. If the organization or repository on
Upbound is ever renamed, change the job's `--repository`, that line of the docs
and the test together.

## When the job fails

Nothing waits for it, so the release is out either way. Fix the cause, then
re-run the job.

- `401 Unauthorized` from `xpkg.upbound.io` (at the login, or when it asks
  whether the version is there): the token was revoked or expired, or the robot
  lost write permission on the repository. Make a new token, set
  `UPBOUND_ROBOT_TOKEN` again, and re-run.
- `Could not tell whether ghcr.io/oneuptime/provider-oneuptime:v<version> is published`:
  GHCR did not answer. Re-run.
- `No --from registry has v<version>`: GHCR does not have the version, so
  nothing was copied. `publish-crossplane-provider` publishes it first; this
  job runs only after that job succeeds.
- A warning that the Upbound package "is another package of the same version":
  Upbound has other bytes under that tag. Both stay as they are, since a
  published package is never changed, and that package gets no icon. The next
  version is copied as usual. A copy that has the icon is not another package:
  it holds GHCR's manifest for each platform.
- `append of the package extensions` failed (`up` could not reach or write to
  `xpkg.upbound.io`): the copy is there without the icon, and nothing was
  signed. Re-run: the job does not copy it again, and appends the icon to it.
- `after the append, which is not`, then `so it is not signed`: `up` wrote an
  index whose manifest for a platform is not GHCR's. That is a fault in `up`,
  so do not re-run as it is. Compare the two with the commands in
  [Check that it worked](#check-that-it-worked), put GHCR's package back under
  the tag
  (`docker buildx imagetools create --tag xpkg.upbound.io/oneuptime/provider-oneuptime:v<version> ghcr.io/oneuptime/provider-oneuptime@<GHCR's digest>`),
  and move `up`'s pin to a version without the fault before you re-run.

To stop publishing to Upbound, delete the two secrets. The job is then skipped
with its notice again.
