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

## What is on Upbound

Set up on 1 December 2026 ([History](#history)):

| What           | Where and how                                                                                                                                                                                                       |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Organization   | `oneuptime` ("OneUptime"), on Upbound's free Community plan. Its one admin signs in at [accounts.upbound.io](https://accounts.upbound.io) with GitHub, as `simlarsen`.                                              |
| Repository     | `xpkg.upbound.io/oneuptime/provider-oneuptime`: public, published on the Marketplace, listing tier Community. Managed at `https://marketplace.upbound.io/manage/oneuptime/repositories/provider-oneuptime/details`. |
| Listing        | `https://marketplace.upbound.io/providers/oneuptime/provider-oneuptime/`, since v18.2.0.                                                                                                                            |
| Team           | `crossplane-provider-release`, with Write on the repository.                                                                                                                                                        |
| Robot          | `oneuptime`, in that team, with the token `githubpublishing`.                                                                                                                                                       |
| GitHub secrets | `UPBOUND_ROBOT_ACCESS_ID` (the token's access ID) and `UPBOUND_ROBOT_TOKEN`, on `OneUptime/oneuptime`.                                                                                                              |

The Community plan costs nothing and allows unlimited public repositories
(Upbound's pricing page, December 2026); the paid plans start at Standard, from
$1,000 a month. Upbound's console offers "free credits" on every page:
accepting them starts a 90-day trial of a paid plan, and charges apply once it
ends or the credits run out. The listing needs none of it, so leave the offer
alone unless OneUptime decides to pay for Upbound.

## Keeping it running

- **Rotate the token.** On the robot `oneuptime`'s page
  (`https://accounts.upbound.io/o/oneuptime/robots`, then the robot), create a
  token. Its access ID and token are shown once, so set both secrets from it
  straight away (step 5 below), and delete the old token once the next
  release's Upbound job has passed. The robots list's **Tokens** column can
  read 0 while the robot has a token: open the robot to see its tokens.
- **Give another maintainer access.** The organization has one admin. Invite
  another maintainer as an admin in the organization's **Users** settings, so
  the listing does not depend on one person's sign-in.
- **After each release,** do what [Check that it worked](#check-that-it-worked)
  says.
- **Stop publishing to Upbound** by deleting the two secrets: the job is then
  skipped with its notice. The repository and its versions stay on Upbound
  until someone deletes them in the repository's **Settings**.

## Setting it up from scratch (a maintainer)

This was done on 1 December 2026. Do it again only if the organization is ever
rebuilt, and check what Upbound's plans cost first: the release does not need a
paid one. Until the two secrets are set, the release keeps publishing to GHCR
and Docker Hub, and the docs keep installing from GHCR.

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
   value, so it stays out of your shell history. Run them in a terminal that
   can ask: without one (in a script, or a tool that only captures output),
   `gh secret set` reads the value from standard input instead.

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

## History

Add a row for every change to the organization, the repository, its listing or
the robot's tokens.

| Date       | What happened                                                                                                                                                                                             | Who                                      |
| ---------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------- |
| 2026-12-01 | Upbound account made by signing in with GitHub (`simlarsen`), Upbound's Terms of Service accepted; it made the organization `oneuptime` on the Community plan                                             | Maintainer                               |
| 2026-12-01 | Repository `provider-oneuptime` made public; its Marketplace listing published (Upbound Marketplace Terms of Service accepted); team `crossplane-provider-release` made and given Write on the repository | Claude Code, in the maintainer's browser |
| 2026-12-01 | Robot `oneuptime` made with the token `githubpublishing`; `UPBOUND_ROBOT_ACCESS_ID` and `UPBOUND_ROBOT_TOKEN` set on `OneUptime/oneuptime` from that token                                                | Maintainer                               |
| 2026-12-01 | Robot `oneuptime` added to the team `crossplane-provider-release`                                                                                                                                         | Claude Code, in the maintainer's browser |
| 2026-12-02 | 18.2.0 published `v18.2.0` (`sha256:04e1d61a…`), the first version on Upbound: the listing went live with the placeholder icon                                                                            | Release run                              |
| 2026-12-02 | #11946: every release from the next one on adds OneUptime's icon to its copy                                                                                                                              | Pull request                             |

## Notes for agents driving the browser

- Work in the maintainer's own signed-in Upbound session. Never make Upbound
  accounts or organizations without the maintainer's go-ahead, and never fill
  in, read or copy a robot token: it is shown once, on the robot's page, right
  after it is made, so leave that page to the maintainer. Ask before accepting
  any terms.
- Never click **Claim your free credits today** or **Upgrade to Standard**: they
  start a paid plan's trial.
- Repository settings live under `https://marketplace.upbound.io/manage/oneuptime/`,
  and the organization's teams, robots and users under
  `https://accounts.upbound.io/o/oneuptime/`. A team gets its permission on a
  repository from the repository's **Permissions** tab, not from the team's page.
- If clicks or screenshots stop working in a tab, often after a form was
  filled, open the page in a new tab.
