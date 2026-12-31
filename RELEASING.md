# Releasing OneUptime

How a OneUptime release is cut, made green and shipped - for the people and the
agents who do it. Releases run as a loop: as soon as one is out, the next one is
cut from `main`, once `main` has pull requests the last one did not ship.

The other release guides cover one part each:
[the mobile apps](packages/MobileApp/RELEASING.md),
[the agent package managers](Scripts/PackageManagers/README.md),
[Slack](Docs/releasing/slack-app.md) and
[Microsoft Teams](Docs/releasing/microsoft-teams.md),
[the GitHub Apps](Docs/releasing/github-app.md),
[the cloud marketplaces](Docs/releasing/cloud-marketplace.md) and
[self-hosted marketplace editions](Docs/releasing/self-hosted-marketplace.md).
Release notes are written from pull request titles; AGENTS.md's "Release notes"
section says how to title a change.

## What a release is

- `VERSION` holds the version (`14.0.106`). Every internal `package.json` and the
  `package-lock.json` beside it carry the same version, and so do the Rust
  workspaces (`rust/` and `ee/Rust/`: their `Cargo.toml` files and the local
  crates of each `Cargo.lock`), whose version the server, the CLI, the Runner
  and the agent report where `APP_VERSION` is not set;
  `node Scripts/Install/SyncPackageVersions.js` writes them and
  `node Scripts/Install/SyncPackageVersions.js --check` (run by the commit hook
  and by the release run) fails on any drift.
- Please mention all the PR's you're including in the release in the Release PR.
- A push to the `release` branch starts the release run,
  `.github/workflows/release.yml` ("Push Release Images to Docker Hub and GitHub
  Container Registry"). It refuses a version that already has a GitHub release.
- The run audits every npm lockfile and both Rust workspaces
  (`dependency-audit`), audits the Android agent's Gradle runtime dependencies
  (`gradle-dependency-audit`), audits the generated Go Terraform provider with
  `govulncheck` (`generate-terraform-provider`), builds and pushes every image
  (Docker Hub and GHCR), generates multi-arch CycloneDX SBOMs (`generate-sboms`)
  and scans them for fixable critical, high or known exploited vulnerabilities
  (`scan-sbom-vulnerabilities`, see "When the release run fails"), runs the
  release E2E suites (SaaS, self-hosted, enterprise) against those images, runs
  the release before on the database this release migrated
  (`test-previous-release-on-new-schema`, see "When the release run fails"),
  updates the release before to this one with the commands people type
  (`test-update-from-previous-release`, see there too), checks that
  the docs' screenshots still show the pages they picture (`docs-screens`, the
  Docs Screenshots workflow), publishes the npm packages and the Terraform
  provider, then:
  - `push-release-tags` ("Push release tags before GitHub release") moves the
    images' `release` tags,
  - `helm-chart-deploy` publishes both Helm charts,
  - `draft-github-release` writes the notes (`Scripts/Release/GenerateReleaseNotes.js`)
    and `finalize-github-release` ("Publish GitHub release") publishes the
    GitHub release with its assets,
  - then the MCP Registry, the coding-agent plugin and the infrastructure
    agent's apt/yum, Homebrew and winget packages.
- A run takes 8 to 10 hours: its jobs queue behind the organization's
  concurrent-job limit.
- OneUptime has released when the GitHub release for the version is published
  (`gh release view 14.0.106`), the run's `push-release-tags`,
  `helm-chart-deploy` and `finalize-github-release` jobs succeeded, and every
  other job either succeeded or failed for a reason written down (see "When the
  release run fails").

`release` only ever moves by merging a release branch into it.

## The release loop

The example is 14.0.106; use the next patch version after the latest GitHub
release (`gh release list --limit 1`).

### Decide on the release version

- **Major** - only when the release ships a new product: a new entry in the
  products menu, with a new key in `packages/Common/Types/Product/ProductKey.ts`.
  Then give the upgrading guide (`installation/upgrading.md`) its section for
  the new major version, in every docs language.
- **Minor** - new features, or breaking changes, and no new product. A breaking
  change alone never makes a major version: its title's `!` lists it under
  "Breaking changes" in the release notes, so its title says what anyone who
  upgrades must do.
- **Patch** - only fixes.

### 1. Cut the release branch from `main`

```bash
git fetch origin main
git checkout -b release-14.0.106 origin/main
```

Name it `release-<version>`. (`release/<version>` cannot exist beside the
`release` branch: git keeps `release` as a file where `release/` would be a
folder.)

A hotfix, for a fix that cannot wait for the rest of `main`, is cut from
`release` instead (`git checkout -b release-14.0.106 origin/release`) and has
only that fix. The other steps are the same.

A release cut from `main` has to have what the hotfixes before it fixed. List
their commits, from the last release that was cut from `main` (14.0.100 here):

```bash
git fetch origin release
git log --no-merges --oneline 14.0.100..origin/release
```

Go through them one by one, and see in `main`'s code, not by a title, that it has
what each fixed: what it lacks, this release takes from the servers again. (A
squashed hotfix is one line; its pull request lists its commits.) Bring what is
missing into `main` first, and cut the branch after that. Only then tell git, on
the branch, that it has them:

```bash
git merge -s ours -m "Record the hotfixes since 14.0.100, which main has" origin/release
```

`-s ours` keeps the branch's files as they are and takes nothing from `release`,
so it settles conflicts and brings no fix. Without it the pull request of step 3
conflicts wherever `main` and a hotfix that step 7 did not merge changed the same
lines: in 209 files for 18.8.0, as `main` had none of 18.7.1 to 18.7.6. git
answers "Already up to date" when there is nothing to record.

### 2. Bump the version

```bash
echo 14.0.106 > VERSION
node Scripts/Install/SyncPackageVersions.js
GH_TOKEN=$(gh auth token) node Scripts/Release/WriteBreakingChanges.js --to main
node Scripts/Release/NameUpgradeNotes.js
git add -A VERSION '*package.json' '*package-lock.json' HelmChart/Public/oneuptime/files/breaking-changes.json \
  HelmChart/Public/oneuptime/docs/upgrade-notes.md
git commit -m "chore: bump version to 14.0.106"
```

The commit is `VERSION`, the package.json / package-lock.json pairs, about 55
files, the list of breaking changes and the chart's upgrade notes, nothing else.

`WriteBreakingChanges.js` adds the release's breaking changes, as its notes will
list them, to the list every release ships
(`HelmChart/Public/oneuptime/files/breaking-changes.json`): `npm run update`
prints the ones between the release that runs and the new one without asking
GitHub. After a fix with a `!` lands on the release branch, run it again with
`--to release-14.0.106` and commit the list. `Tests/Ops/BreakingChanges.test.js`
fails while the list does not run through `VERSION`.

`NameUpgradeNotes.js` gives the chart's upgrade notes their release: a change
merged into `main` writes its note as "Unreleased (after 14.0.105)", after the
version `main` has, and the command puts the new version there.
`Tests/Ops/HelmUpgradeNotesNamed.test.js` fails while a note waits for a release
that is out.

### 3. Push it and open the release pull request into `release`

```bash
git push origin release-14.0.106
gh pr create --base release --head release-14.0.106 --title "Release 14.0.106"
```

Every workflow that runs on `pull_request` runs on it - Compile, Common Jobs,
Common Test, App Test (with its Dashboard Offline UI groups), Enterprise Edition
Test, Rust Test, Ops Config Test, the Terraform workflows, Build, the
agents' tests, the OpenStack and eBPF E2E suites and the rest - on the merge of
the branch into `release`, which is exactly the tree the release run will build.
Its checks are the release's gate. In the description, say what the release is
(`main` at which commit), and keep a list of the fixes made in the branch.

Keep the title starting with "Release": the release notes leave a pull request
into `release` with such a title out (`RELEASE_GATE_TITLE` in
`Scripts/Release/GenerateReleaseNotes.js`) and list each fix made in the branch
as a commit of its own, under its title's type and area.

The docs screenshot check is not one of those checks: it runs in the release
run, and a stale screenshot holds the release there. Run it on the branch as
well, so a stale one is found before the merge:

```bash
gh workflow run docs-screens.yml --ref release-14.0.106
```

The Data Security AI eval runs on the release pull request only when the
release changes one of Data Security's AI prompts. Run it on the branch every
time, so each of Data Security's AI features is measured on its fixed cases
before it ships (Docs/ai/evals.md):

```bash
gh workflow run data-security-ai-eval.yml --ref release-14.0.106
```

Its Eval job fails when a feature scores under its threshold
(`DataSecurityAiFeature::threshold` in
`rust/crates/ou-ai-eval/src/data_security.rs`). Fix the prompt in the release
branch; when the run says the model had an off night rather than a broken
prompt, run it again with more runs a case (`-f repeat=3`). A run whose Eval job
is skipped has measured nothing: the repository secret `AI_EVAL_LLM_API_KEY`,
the model's key, is not set.

### 4. Give the release the runners

```bash
bash Scripts/Release/PrioritizeReleaseRuns.sh release-14.0.106
```

Leave it running (in its own terminal, or in the background with its output in a
log) until the release has shipped. Once a minute it cancels every queued or
running workflow run whose branch is neither `release-14.0.106` nor `release`:
pushes to `main`, other pull requests, scheduled runs. The organization's
concurrent-job limit is shared, and other pull requests' checks, `main`'s test
images (`test-release.yaml`) and the nightly runs would otherwise keep the
release's own jobs queued for hours. (`main` no longer runs every pull request
check again on each merge: those run nightly on `main` instead,
`Tests/Ops/PullRequestChecksNotOnPush.test.js`.) Cancelled runs can be re-run
once the release is out; nobody waits on `main`'s CI while a release is in
flight. It leaves the scheduled security scans and the stable channel's daily
promotion alone (Vulnerability Re-scan, Dependency Audit's weekly run, CodeQL
Advanced's nightly scan on `main`, and Promote a Release to the Stable Channel,
`KEPT_SCHEDULED_SCANS` in the script): with a release most days, cancelling
them hid newly published vulnerabilities and left `main` without a completed
nightly CodeQL scan. Pull request runs of those workflows for other pull
requests are still cancelled.

### 5. Fix every red check in the release branch

Each failure is fixed in `release-14.0.106` itself, at its root cause, and pushed
there as soon as it is verified locally - do not wait for CI between fixes; every
push restarts the pull request's checks with all fixes so far.

- Read a failure with `gh run view --job <job id> --log-failed` (save it to a
  file and grep it - they run to hundreds of thousands of lines).
- Find the commit that broke it (`git log -S`, `git log -p -- <file>`,
  `git blame`) and what it meant to do. Usually a change was right and a test,
  fixture, guard, translation or doc was not updated with it; sometimes the change
  itself is wrong. Fix whichever side is wrong.
- Never skip, delete, `.skip` or loosen a test, raise a limit or a timeout to get
  past it. A test changes only when it is out of date with an intended change,
  and then it checks the new behaviour.
- Commit each fix on its own, titled as a release-note line
  (`test(terraform): ...`, `fix(ci): ...`, `fix(incidents): ...`), then
  `git fetch origin release-14.0.106 && git rebase origin/release-14.0.106 && git push origin HEAD:release-14.0.106`.
- When many checks are red, split them by area (compile, lint, Postgres suites,
  Common Test, App Test, the browser suites, ...) between people or agents, each
  in a worktree of their own, all pushing to the release branch. Run single test
  files locally, not whole folders.
- `Build / Vulnerability gate` is red when an image the release would ship has a
  critical, high or known exploited vulnerability that a newer version fixes.
  Its run summary names each thing to upgrade, the vulnerabilities and fixed
  versions, and the Dockerfile lines that pin it. Upgrade it in the release
  branch (and what the Ops tests keep in step with it, such as `IronBank/` and
  `.oss-scanner/`). When no release of it has the fix yet, accept it in
  `Scripts/Security/image-vulnerability-exceptions.json` with a reason, an
  `expires` date at most 90 days ahead, and the issue that tracks it; the
  header of `Scripts/Security/ImageVulnerabilities.js` says how. A finding
  with no fix yet never fails the gate. A fix that Debian or Alpine published
  since the images were built needs no upgrade: run the workflow again, as the
  summary then says (`gh run rerun <run id>`, all of it). What is found in the
  browser runner's Firefox and Chromium fails the gate only once a newer
  Playwright brings a newer one, as nothing else does; until then the summary
  lists it, and says so.
- After every push to the release branch, merge the branch into `main`:

  ```bash
  bash Scripts/Release/MergeReleaseBranchIntoMain.sh release-14.0.106
  ```

  It computes the merge without a checkout, pushes "Merge release-14.0.106 into
  main", and does nothing when `main` already has the branch. So `main` gets each
  fix as soon as it exists, and the pull requests merged into `main` meanwhile
  are built on them. On a conflict it pushes nothing and prints the files: merge
  those by hand, keeping both sides' intent. The merges only go this way - the
  release branch never takes `main`'s new commits; whatever `main` merges after
  the cut waits for the next release.

### 6. Squash the release pull request when every check is green

```bash
gh pr checks <number>          # every check passed or skipped
gh pr merge <number> --squash --subject "Release 14.0.106 (#<number>)" --body ""
                               # --admin if the code-owner review is still missing
```

Squash it, for the servers' sake. A server installed as the Docker Compose guide
says holds one commit of `release`, and git gives its next update everything
behind the new commit up to that one. Behind a squash is the release before.
Behind a merge commit of a branch cut from `main` is all of `main`: 25 GB for
each server, some with a disk of 20 GB (#20761). A branch cut from `release`, as
a hotfix's, starts at that commit itself, so its pull request may be merged
either way (`--merge` too).

The push to `release` starts the release run. Its first job, `read-version`,
fetches the commit as such a server would (`Scripts/Release/CheckReleaseHistory.sh`)
and refuses it, before anything is published, when more is behind it than what
is new. (For a new minor or major version it also lists the hotfixes of step 1
in its log.) When it refuses a merge commit, put `release` back to the commit it was
at and the branch back on GitHub, and squash it in a pull request of its own,
whose tree is the one that passed the checks:

```bash
git fetch origin release
git push origin 'origin/release^2:refs/heads/release-14.0.106'
git push --force-with-lease origin 'origin/release^1:refs/heads/release'
```

Keep the subject "Release <version> (#<number>)": step 7 finds the pull request
by it. GitHub keeps the pull request's commits, and the release notes list what
they brought (`Scripts/Release/ReleaseHistory.js`).

### 7. Merge the release branch into `main` right away

As soon as the pull request is merged - not once the release run has finished -
merge the branch into `main` one last time:

```bash
bash Scripts/Release/MergeReleaseBranchIntoMain.sh release-14.0.106
```

GitHub deletes the branch when its pull request merges, so the script finds the
branch's last head by what `release` holds of it, and merges that, saying so
(#10981):

- a squash, "Release 14.0.106 (#<n>)": the head GitHub keeps of the pull request;
- a hotfix merged with a merge commit: the second parent of `release`'s merge
  commit, "Merge pull request #<n> from OneUptime/release-14.0.106".

When the branch's name was merged more than once, it takes the latest. It
refuses, and pushes nothing, a branch that is neither on GitHub nor merged into
`release`: check the name with `git ls-remote --heads origin 'release-*'`.

It also records a squash in `main`, with a commit that has it as its second
parent ("Record release-14.0.106, squashed into release, in main"). Without that
git does not know that `main` has what the squash did, and the next release's
pull request conflicts wherever `main` has changed since. So run it for every
release, one after another, also when step 5 has merged the branch already.

Then `main` has the version bump and every fix the release ships, and the next
release branch starts from them.

### 8. Follow the release run until OneUptime has released

```bash
gh run list --workflow release.yml --branch release --limit 1
gh run watch <run id>
gh release view 14.0.106
```

Keep `PrioritizeReleaseRuns.sh` running through it. The release is out when
"What a release is" above holds.

#### When the release run fails

- A job that failed for a transient reason (a registry timeout, a runner lost):
  `gh run rerun <run id> --failed`.
- `read-version` refused it because Rust Test has not passed for the commit: the
  pull request was merged before its checks were done, and nothing is built
  yet. Let a Rust Test run of the pull request's last commit pass, repeating the
  jobs that failed by chance (`gh run rerun <its run id> --failed`). Then cancel
  what is left of the release run, as the Terraform jobs do not wait for
  `read-version` (`gh run cancel <run id>`), and once it has ended,
  `gh run rerun <run id> --failed`.
- A failure in the code, before anything was published: fix it in a release
  branch of the same name, cut from `release` as a hotfix's is
  (`git checkout -b release-14.0.106 origin/release`), and go through steps 3
  to 7 with it again. The version has no GitHub release yet, so the new run
  goes ahead, and its notes list what both pull requests brought. If the first
  run published the Terraform provider, the new run leaves it as it is: a
  published provider release is never changed, since the registries keep the
  checksums of what they first read
  ([Scripts/TerraformProvider/README.md](Scripts/TerraformProvider/README.md#-publishing)).
  So it does the Helm charts and the Crossplane package (#11506):
  `helm-chart-deploy` packages only the chart versions `OneUptime/helm-chart`
  lacks, and pushes nothing when it has both, and `publish-crossplane-provider`
  pushes `provider-oneuptime:v<version>` only to a registry that lacks it,
  copying it there from the other registry when that one has it. Flux, Argo CD
  and Crossplane keep a chart or package by its version, so a change to either
  ships with the next version.
- A Terraform provider version that `terraform init` refuses with "checksum
  list has unexpected SHA-256 hash": publish its provider again as the next
  patch version, with **Republish a Terraform provider version**
  (`gh workflow run terraform-provider-republish.yml -f from=17.1.0 -f version=17.1.1`).
- `check-terraform-provider-registries` failed: what a registry read for the
  provider version just published is not what its release serves, or
  registry.terraform.io did not list it within half an hour. Its log says which,
  platform by platform. A version the registry does not list: resync the
  provider on its settings page at registry.terraform.io, which re-creates the
  webhook. Checksums that differ: the release's assets changed after the
  registry read them, which no registry mends; publish the provider again as the
  next patch version, as above
  ([Scripts/TerraformProvider/README.md](Scripts/TerraformProvider/README.md#-publishing)).
- Never re-run a release run from before 17.3.0: a re-run runs its own commit's
  scripts, and before 17.3.0 the provider's publish script uploaded a rebuild
  over a published release, which is how 14.3.0 to 17.2.0 broke (#11016).
- A job re-run after the GitHub release was published changes nothing on the
  release (#11466). A new run for the version, and "Re-run all jobs", stop at
  `read-version`, which refuses a published version. But re-running one job
  re-runs every job after it too, and so do `--failed` re-runs:
  `infrastructure-agent-build`, `draft-github-release` and
  `finalize-github-release` can run again against the published release. Then
  `draft-github-release` warns that it is published and makes no draft, and
  `finalize-github-release` attaches nothing and checks that the
  infrastructure agent the run built is the one published: the checksums file,
  every file it lists, and the MSIs and their SBOMs, byte for byte (#11504). A
  second build of the same commit is the same bytes, so it is, and the
  `publish-infrastructure-agent-*` jobs go on and publish only what apt, yum,
  Homebrew and winget lack. When the files differ, `finalize-github-release`
  fails, and nothing is published anywhere else with checksums the release
  does not hold. The MSIs are built with the runner's wixl: a re-run on a
  runner image with another one makes other MSIs, and the check names them.
  `helm-chart-deploy` and `publish-crossplane-provider` run again too, and keep
  the charts and the package published, as above (#11506).
- Never re-run a job of a release run of 18.0.0 or earlier once its version
  is published: that run's own `draft-github-release` turns the published
  release back into a draft, and its `finalize-github-release` uploads the
  run's build over the release's files, whose SHA-256s the package managers
  recorded. A run whose `draft-github-release` has the step "Look for this
  version's published release" is safe to re-run.
- `finalize-github-release` failed with "GitHub refused to create tag": `main`'s
  `.github/workflows` changed after the release was cut, and GitHub can refuse
  the run's token a tag at a commit whose workflows differ from `main`'s. It
  refuses a person none: publish the draft from the Releases page, which makes
  the tag at the run's commit. Then `gh run rerun <run id> --failed`: the job
  finds the release published, and the jobs after it go on.
- `test-previous-release-on-new-schema` failed, and `push-release-tags` waits
  for it. It runs the release before (the newest release tag below `VERSION`)
  as a Helm rollout and a rollback run it: on a new database with its own smoke
  specs (step 1), then this release on that database, whose app runs its
  migrations (step 2), then the release before's services again on this
  release's schema, with the same specs (step 3). Its log says which step
  failed:
  - Step 1: the release before, its images or the runner, not this release.
    Re-run the job.
  - Step 2: this release did not start on a database the release before had
    used. A migration that fails on rows (a `NOT NULL` column added without a
    default, say) fails every upgrade: fix it in the release branch, as in
    step 5. A registry or runner failure: re-run the job.
  - Step 3: the release before does not work on the schema this release's
    migrations leave. Step 2's log lists those migrations, and the app's errors
    in step 3's log name the column or table. That is a failure in the code:
    change the migration in the release branch so the release before keeps
    working
    ([Docs/migrations/README.md](Docs/migrations/README.md#the-release-before-keeps-working)),
    as in step 5.
  - "has none of the smoke specs": `SMOKE_SPECS` in `release.yml` names none
    the release before has. Name some it has.
- `test-update-from-previous-release` failed, and `push-release-tags` waits for
  it. It installs the release before on the runner, as the Docker Compose guide
  says, and makes in it what people have there. Then it releases this commit on
  the runner alone, and runs `npm run upgrade` while it opens the public status
  page twice a second. The step that failed says what it is about:
  - "Release the release before", "Install it" or "Make in it what people have":
    the release before, its images or the runner, not this release. Re-run the
    job. When it fails there again, `Scripts/Release/UpdateCheck.js` asks the
    release before for something it does not have.
  - "Update, while somebody opens the status page": the upgrade stopped, with
    the reason, or the page was away for longer than the seconds allowed. The
    log says from when to when, and what was answered. The ingress is replaced
    in about two seconds: once in a while a busy runner takes longer, so re-run
    the job, and take a second failure for this release's.
  - "Look for what people had": each line `WRONG:` names something an update to
    this release takes from everybody. That is a failure in the code: fix it in
    the release branch, as in step 5.
- `dependency-audit` failed, and `publish-npm-packages`, `push-release-tags`
  and `finalize-github-release` wait for it. It runs
  `Scripts/Security/npm-audit-check.sh` across every npm lockfile and
  `cargo deny --locked check advisories` in `rust/` and `ee/Rust/`. Upgrade
  the vulnerable dependency (or document an exception in
  `Scripts/Security/npm-audit-exceptions.json` / `rust/deny.toml` /
  `ee/Rust/deny.toml`) in the release branch, as in step 5.
- `gradle-dependency-audit` failed, and `push-release-tags` and
  `finalize-github-release` wait for it. It resolves
  `agents/AndroidAgent`'s `releaseRuntimeClasspath`, writes a CycloneDX SBOM,
  and scans it with Grype via `Scripts/Security/gradle-audit-check.sh` (failing
  only on unexcepted fixable critical, high or known exploited findings).
  Upgrade the catalog version in `agents/AndroidAgent/gradle/libs.versions.toml`
  (or accept it in `Scripts/Security/gradle-vuln-exceptions.json` when no
  upstream fix exists yet), as in step 5.
- `generate-terraform-provider` failed in `Audit generated provider Go
  dependencies with govulncheck`: `Scripts/Security/run-govulncheck.sh` found a
  reachable Go vulnerability with a fixed version in the generated provider or
  Go stdlib (unfixable and uncalled findings never fail it). Upgrade the module
  or Go pin in `.github/actions/setup-release-toolchain/versions.env` (or
  accept it in `Scripts/Security/go-vuln-exceptions.json` when blocked
  upstream), as in step 5.
- `scan-sbom-vulnerabilities` failed, and `push-release-tags` and
  `finalize-github-release` wait for it. It writes a Grype report for every
  multi-arch release SBOM, uploads `release-vulnerability-reports`, and then
  runs the same fixable-vulnerability gate as `Build / Vulnerability gate`
  (`Scripts/Security/ImageVulnerabilities.js gate`). A finding with no fix yet
  never fails it.
  - A fix that Debian or Alpine published after the images were built, in a
    package that no Dockerfile pins (OpenSSL's library, for example): nothing
    has to be changed. Once the run has ended, run all of it again:
    `gh run rerun <run id>`, without `--failed`, which would scan the same
    images again. Each image takes its distribution's newest packages when it is
    built, distroless's libraries too, before Google has built distroless again
    (`Scripts/Docker/NewerDebianLibraries.sh`). The run's summary says so where
    this is enough. The version has no GitHub release yet, so the run goes
    ahead, and what the first one published stays as it is.
  - A fixable critical, high or known exploited vulnerability (for example an
    `arm64`-only finding or an advisory published after the release pull
    request passed): its run summary names what to upgrade, the Dockerfile or
    lockfile lines that pin it, and how to clear it. Upgrade it in the release
    branch (or accept it with a time-bounded entry in
    `Scripts/Security/image-vulnerability-exceptions.json` when no upstream
    release fixes it yet), as in step 5.
  - A transient Grype database or scanner failure: `gh run rerun <run id> --failed`.
- `docs-screens / Draw every docs screenshot again` failed: a docs screenshot
  no longer shows its page, and `push-release-tags` waits for it. Its log names
  the shots. That is a failure in the code: draw them again in the release
  branch with `cd packages/E2E && npm run docs-screens` (it needs no server),
  and commit the pictures and fingerprints it changes.
- A failure after the GitHub release was published, in a job that only publishes
  elsewhere (a package manager): re-run it once its cause is fixed, or fix it in
  the next release. `Publish the infrastructure agent to winget` depends on
  Microsoft's review of the pull request it opens: see
  [Scripts/PackageManagers/README.md](Scripts/PackageManagers/README.md).
- `publish-android-to-play-store` and `publish-ios-to-app-store` are skipped
  unless the run is dispatched with them turned on:
  [packages/MobileApp/RELEASING.md](packages/MobileApp/RELEASING.md).
- `Publish the Android agent to Google Play` is skipped, with a notice naming
  what is missing, until its repository secrets are set; once they are, it
  uploads a draft to the internal track for a maintainer to roll out:
  [agents/AndroidAgent/RELEASING.md](agents/AndroidAgent/RELEASING.md).
- `Publish the Crossplane provider to the Upbound Marketplace` is skipped, with
  a notice naming what is missing, until its repository secrets are set; once
  they are, it copies the package GHCR has to the Upbound Marketplace, adds
  OneUptime's icon to the copy, and signs it. Nothing waits for it, so when it
  fails the release is out anyway: re-run it once its cause is fixed
  ([Scripts/CrossplaneProvider/RELEASING.md](Scripts/CrossplaneProvider/RELEASING.md)).

### 9. Start the next release - if `main` has something new

Once OneUptime has released, see whether any pull request has merged into `main`
since the release was cut:

```bash
GH_TOKEN=$(gh auth token) node Scripts/Release/GenerateReleaseNotes.js --from 14.0.106 --to main
```

These are the notes the next release would have now: what `main` has and
14.0.106 does not.

- Something listed: go back to step 1 with the next patch version, cut from
  `main` as it is now, and restart `PrioritizeReleaseRuns.sh` with the new
  branch's name.
- Nothing listed: there is nothing to release. Stop `PrioritizeReleaseRuns.sh`,
  so `main` and pull requests get their CI again, and check again later; cut the
  next release when something has merged.

## The stable channel

Installs that want fewer updates follow the stable channel instead of `release`
(`APP_TAG=stable` on Docker Compose; the upgrade guide's "Release channels" says
how). Once a day, `.github/workflows/stable-channel.yml` ("Promote a Release to
the Stable Channel") moves it to the newest release that has been out for 7 days
with no fix release of its major and minor version. `Scripts/Release/StableChannel.js`
picks the release and says why in the run's log. The run then moves the `stable`
branch to the release's tag, moves the `stable` and `enterprise-stable` tags of
the app, probe, runner and nginx images, and of the sip-voice-gateway and
browser-runner images when the release published them, and puts "Stable channel"
at the top of the release's
notes on GitHub, which the update check of an install on the stable channel
looks for. It never touches `release`, and the release loop does not wait for
it. `PrioritizeReleaseRuns.sh` never cancels it.

- It never skips a major version, and it moves into one only once the release's
  own upgrade guide has that major's "### What you need to do for 18" under
  "## Upgrading from OneUptime 17 → 18". Until then the run says the release
  waits, and stable stays where it is.
- To see which release it would promote, run it with the dry run:
  `gh workflow run stable-channel.yml -f dry_run=true`.
- A run that failed can be run again: each step moves what it moves to the same
  release.
- The SIP Voice Gateway (published from 18.5.0 on) and Browser Runner are
  optional images that older releases did not publish, so the run first asks
  GHCR for the release's tag of each (`STABLE_IMAGES_IF_PUBLISHED`). When GHCR
  answers that tag is not found, the release is older than the image: the run
  skips that image with a notice, and moves the other images. Any other answer
  fails the run once the other images have moved; run it again once GHCR
  answers.
- A new image that `docker-compose.yml` runs by `APP_TAG` goes in
  `STABLE_IMAGES`, or in `STABLE_IMAGES_IF_PUBLISHED` while a release the
  channel may still promote is older than it, in `stable-channel.yml` and in
  `Scripts/Release/StableChannel.js`. `Tests/Ops/StableChannel.test.js` fails
  until it is in one of them.
- `stable` moves by fast-forward only, as `npm run update` follows it with
  `git merge --ff-only`. When the push is refused as not a fast-forward,
  `stable` has a commit that `release` does not have. Find out why before you
  move it by hand.
- The run pushes `stable` with the `STABLE_BRANCH_DEPLOY_KEY` secret: the
  private key of a deploy key of this repository with write access. Without it
  the run pushes with its own `GITHUB_TOKEN`, which GitHub refuses whenever the
  release changed a file under `.github/workflows/` ("without `workflows`
  permission"), and `stable` stays where it is. To set it up, once:

  ```bash
  ssh-keygen -t ed25519 -N "" -C "stable channel" -f stable-branch-key
  gh repo deploy-key add stable-branch-key.pub --allow-write --title "Stable channel"
  gh secret set STABLE_BRANCH_DEPLOY_KEY < stable-branch-key
  rm stable-branch-key stable-branch-key.pub
  gh workflow run stable-channel.yml
  ```

- The first run creates the `stable` branch. A ruleset or branch protection
  that stops GitHub Actions or the deploy key from creating or pushing `stable`
  stops the channel, so allow fast-forward pushes to `stable` from both.

## Vulnerabilities found after a release

Most vulnerabilities are published after the release that ships them. Every
night the Vulnerability Re-scan (`.github/workflows/vulnerability-rescan.yml`)
scans the latest release's own SBOMs with that night's vulnerability database
and keeps one issue, labelled `security`, per thing to upgrade (a base image, a
binary, a package) that has a critical, high or known exploited vulnerability
with a fix. Each issue says which images ship it, each vulnerability and its
fixed versions, the lines that pin it, and how to check the fix, so a person or
an agent can pick it up like any bug: the fix goes into `main` and ships with
the next release, and the issue closes itself once a release no longer ships
what it names. Closing one as not planned stops it being opened again; an entry
in `Scripts/Security/image-vulnerability-exceptions.json` that names an issue
keeps the run from opening another for what it accepts. The issue for the
browser runner's Firefox and Chromium opens once a newer Playwright than
`main`'s brings a newer one: upgrade it before the next release, whose gate
stops on it.
