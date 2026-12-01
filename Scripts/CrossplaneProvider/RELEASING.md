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
digest, to `xpkg.upbound.io/oneuptime/provider-oneuptime`, and signs the copy.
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

## Check that it worked

- The job's log ends with `Signed xpkg.upbound.io/oneuptime/provider-oneuptime:v<version>`.
- Upbound marks the version ACCEPTED in the repository. A REJECTED version says
  why on its status badge.
- The listing at
  `https://marketplace.upbound.io/providers/oneuptime/provider-oneuptime/`
  shows the version.
- The copy is the package GHCR has (both commands print the same digest), and
  its signature verifies:

  ```bash
  docker buildx imagetools inspect ghcr.io/oneuptime/provider-oneuptime:v<version> --format '{{json .Manifest}}'
  docker buildx imagetools inspect xpkg.upbound.io/oneuptime/provider-oneuptime:v<version> --format '{{json .Manifest}}'
  cosign verify xpkg.upbound.io/oneuptime/provider-oneuptime:v<version> \
    --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com
  ```

Once the listing is live, name it in the docs' **Install the provider** section,
in all 17 languages (`packages/App/FeatureSet/Docs/Content/<lang>/crossplane/index.md`;
`CrossplaneDocsTranslations.test.ts` checks every translation against English).
Keep GHCR as the package the docs install. `CrossplaneDocsFacts.test.ts` holds
the pages to the repositories they name, so add the Upbound one there.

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
  published package is never changed. The next version is copied as usual.

To stop publishing to Upbound, delete the two secrets. The job is then skipped
with its notice again.
