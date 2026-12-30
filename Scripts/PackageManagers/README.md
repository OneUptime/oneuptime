# The infrastructure agent in package managers

Every release puts the OneUptime infrastructure agent
(`rust/bins/oneuptime-agent`, the unified Rust agent for Server / VM monitors)
in the package managers that fleet tools such as Ansible, Intune and SCCM
install from. It is also on each GitHub release and behind the install script,
as before.

| Package manager | Where | How people install it |
| --- | --- | --- |
| apt (Debian, Ubuntu) | `https://packages.oneuptime.com/deb`, the GitHub Pages site of `OneUptime/packages` | `apt-get install oneuptime-infrastructure-agent` |
| yum and dnf (RHEL, Rocky, Alma, Fedora, Amazon Linux) | `https://packages.oneuptime.com/rpm` | `dnf install oneuptime-infrastructure-agent` |
| Homebrew (macOS) | the `oneuptime-infrastructure-agent` cask in `OneUptime/homebrew-tap` | `brew install oneuptime/tap/oneuptime-infrastructure-agent` |
| winget (Windows) | `OneUptime.InfrastructureAgent` in `microsoft/winget-pkgs` | `winget install --id OneUptime.InfrastructureAgent` |

Windows fleets managed with Intune, Configuration Manager or Group Policy
deploy the MSI on each GitHub release instead
(`Scripts/PackageManagers/windows/oneuptime-infrastructure-agent.wxs`, built by
`Scripts/PackageManagers/BuildMsi.sh`): it installs per machine and a newer MSI
upgrades the agent in place.

The install commands people follow are on the
[Server / VM Monitor](../../packages/App/FeatureSet/Docs/Content/en/monitor/server-monitor.md)
docs page.

## How a release gets there

```mermaid
flowchart TB
    compile["oneuptime-agent-build<br/>cargo build --release --locked (6 targets)"] --> build["infrastructure-agent-build<br/>PackageRustAgentRelease.sh + BuildMsi.sh"]
    build -->|".deb, .rpm, .msi, archives, SBOMs"| packages["release-infrastructure-agent<br/>artifact"]
    build -->|"cask, winget manifests"| manifests["infrastructure-agent-package-manifests<br/>artifact"]
    packages --> finalize["finalize-github-release<br/>publishes the GitHub release"]
    finalize --> aptyum["publish-infrastructure-agent-apt-yum"]
    finalize --> brew["publish-infrastructure-agent-homebrew"]
    finalize --> winget["publish-infrastructure-agent-winget"]
    packages --> aptyum
    manifests --> brew
    manifests --> winget
    aptyum -->|"git push"| pages["OneUptime/packages<br/>packages.oneuptime.com"]
    brew -->|"git push"| tap["OneUptime/homebrew-tap"]
    winget -->|"pull request"| pkgs["microsoft/winget-pkgs"]
```

- `oneuptime-agent-build` compiles the native Rust `oneuptime-agent` binary
  (`rust/bins/oneuptime-agent`) for all six host targets (`linux`, `darwin`,
  and `windows` on `amd64` and `arm64`). `infrastructure-agent-build` then runs
  `Scripts/PackageManagers/PackageRustAgentRelease.sh` and
  `Scripts/PackageManagers/BuildMsi.sh` to package the archives, `.deb`,
  `.rpm`, Windows `.msi` installers, CycloneDX 1.6 SBOMs, checksums file,
  Homebrew cask, and winget manifests. Nothing is published before the GitHub
  release they download from exists.
- The packages, archives, MSIs, SBOMs, and checksums are deterministic for a
  given commit timestamp (`SOURCE_DATE_EPOCH`, #11466, #11504), with syft
  pinned by `.github/actions/setup-release-toolchain` (#11464). A published
  release's files are never overwritten (`--when-published verify-checksums`).
- The three `publish-infrastructure-agent-*` jobs in
  `.github/workflows/release.yml` run after `finalize-github-release`, so only
  for a release that passed its e2e jobs and was published. Each skips a
  version its package manager already has, so a re-run publishes nothing
  twice. Each is skipped with a notice, not failed, while its secrets are not
  set.
- `BuildPackageRepository.sh` adds a release to the apt and yum tree:
  `InRelease` and `repomd.xml.asc` signed, each RPM signed, the indexes served
  by hash and the previous generation kept (so a cached index never meets
  newer files), and the newest ten versions kept.
  `PublishPackageRepository.sh` runs it in a clone of `OneUptime/packages` and
  pushes the result as one commit with no parent, in place of the last one.
  Pages serves only the newest tree, and history would keep every package
  ever published.
- `PublishHomebrewCask.sh` commits the cask to the tap. A tap holds one
  version of a cask, so it never replaces a newer one.
- `PublishWingetManifests.sh` opens the pull request to `microsoft/winget-pkgs`
  from a fork, through the GitHub API (winget-pkgs is too big to clone).
  Microsoft's checks validate it, and a bot or a moderator merges it. The
  script then closes the account's open pull requests for older versions of
  the agent, which the new one supersedes, commenting
  `Superseded by #<number> (OneUptime.InfrastructureAgent <version>).` on
  each. It closes only its own (titled as it titles them, and open from the
  fork's `OneUptime.InfrastructureAgent-<version>` branch), never a newer
  version's, and one it cannot close is a warning, not a failed job. It also
  agrees to Microsoft's CLA on the pull request for HackerBay, Inc. The CLA
  bot asks on every pull request and ignores an agreement posted before it
  has asked, so the script waits up to 15 minutes for the bot's `Needs-CLA`
  label before it agrees, then up to 5 more for the label to go. A label that
  stays is a warning too.

## One-time setup

Until each step is done, its job is skipped with a notice on the release run,
and the release itself is unaffected. The secrets can be repository secrets,
or secrets of the `package-managers` environment, which only these three jobs
use (GitHub creates the environment on the first run that names it).

### apt and yum: packages.oneuptime.com

1. Create the public repository `OneUptime/packages`. Leave it empty: the
   first publish creates `main`.
2. Make a deploy key for it:
   `ssh-keygen -t ed25519 -N "" -C "release.yml: packages" -f packages_deploy_key`.
   Add `packages_deploy_key.pub` to the repository's deploy keys with write
   access. Store `packages_deploy_key` (the private key) as the
   `PACKAGE_REPOSITORY_DEPLOY_KEY` secret, then delete both files.
3. Leave `main` unprotected, or let the deploy key force-push to it: every
   publish replaces the branch's one commit.
4. After the first release publishes, open the repository's Settings → Pages.
   Deploy from a branch, `main`, `/ (root)`. Set the custom domain
   `packages.oneuptime.com` and tick Enforce HTTPS. The publish writes the
   `CNAME` file Pages keeps the domain in.
5. In oneuptime.com's DNS, point `packages.oneuptime.com` at
   `oneuptime.github.io` with a CNAME record.

The repositories are signed with `GPG_PRIVATE_KEY`, the release key
(`key@oneuptime.com`) the Helm charts and the Terraform provider are already
signed with, so there is no new secret for it. Its public key is published as
`https://packages.oneuptime.com/gpg.key`. It must stay an RSA key: rpm on RHEL
8 and older cannot verify any other kind. Machines that installed the agent
trust this key, so replacing it means telling them to fetch the new
`gpg.key`.

GitHub Pages limits a site to 1 GB and asks for under 100 GB of traffic a
month. Ten versions are about 140 MB. If the traffic outgrows Pages, move the
same tree to S3 behind CloudFront and keep the domain: only
`PublishPackageRepository.sh` knows where it lives.

### Homebrew: OneUptime/homebrew-tap

1. Create the public repository `OneUptime/homebrew-tap`. Homebrew finds
   `oneuptime/tap` there by its name. It can start empty, or with a README
   that says `brew install oneuptime/tap/oneuptime-infrastructure-agent`.
2. Add a deploy key with write access, as for `OneUptime/packages`, and store
   the private key as the `HOMEBREW_TAP_DEPLOY_KEY` secret.

### winget: microsoft/winget-pkgs

1. Choose the GitHub account the pull requests come from: a bot account, or
   a maintainer's. Fork `microsoft/winget-pkgs` into it. If the fork belongs
   to an organization instead, set the repository variable
   `WINGET_FORK_OWNER` to that organization.
2. Create a classic personal access token for that account with the
   `public_repo` scope, and store it as the `WINGET_GITHUB_TOKEN` secret. A
   fine-grained token cannot open a pull request on a repository its owner
   does not own.
3. Watch the first pull request ("New package: OneUptime.InfrastructureAgent
   version ..."): a moderator reviews a new package, and later versions merge
   once they pass validation. Microsoft's CLA bot asks the account to agree
   on every pull request, so the job comments
   `@microsoft-github-policy-service agree company="HackerBay, Inc."` on each
   one it opens, once the bot has labelled it `Needs-CLA`: the bot ignores an
   agreement posted before it asks. The account agrees for HackerBay, Inc.:
   an account for another organization needs that changed in the script.

## Checking a release

This README is the runbook for package-manager releases. Use these scripts to
verify a release end to end:

- `ReleaseStatus.sh [<version>]`: where a release has got to in each place,
  checked against the release itself. It verifies the apt and yum signatures
  and the SHA-256s the indexes, the cask and the winget manifest give, and
  reads the winget pull request's labels. It also checks when the signing key
  and the site's certificate expire. It exits 1 on a problem.
- `InstallFromPackageRepository.sh <version> <image>...`: the docs' apt and
  dnf commands, as written, against the live site, in a container of each
  image.
- `InstallFromHomebrew.sh <version>`: the docs' brew command on macOS. It
  fails on anything brew calls deprecated in the cask.

By hand:

```bash
bash Scripts/PackageManagers/ReleaseStatus.sh
brew update && brew info oneuptime/tap/oneuptime-infrastructure-agent
winget show --id OneUptime.InfrastructureAgent --versions
```

## Tests

- `Tests/Ops/AgentReleasePackaging.test.js` (in `npm test` of `Tests/Ops`)
  verifies the native Rust `oneuptime-agent` release jobs in `release.yml`,
  runs `PackageRustAgentRelease.sh` end to end (including deterministic
  reproducibility across repeated runs), verifies the WiX MSI descriptor and
  `BuildMsi.sh`, and exercises `PublishHomebrewCask.sh` against a local git
  repository and `PublishWingetManifests.sh` against a fake `gh`.
- Rust Test's `agent-platforms` job (`.github/workflows/rust.yml`) compiles
  the agent for each target the release builds, on the runner the release
  builds it on, for every pull request that changes `rust/`, and lints the
  code only one system builds: Windows, macOS, FreeBSD, or Linux's static
  programs. On Linux it runs the agent's tests too, with musl, the C library
  of the static programs: Rust Test's other jobs run them with glibc, which
  neither the packages nor the images have (#22180). The agent depends on no
  server crate (`ou-kubectl-policy` holds the kubectl policy it shares with
  the Runner, `ou-resource-policy` the resource command policy the resource
  and host AI agents enforce, and `ou-command-redaction` the redaction of what
  their commands print), so a crate that builds on Linux alone stays out of it
  (#14564).
  It compiles the CLI the same way, for every target but FreeBSD. The CLI does
  share a crate with the server, `ou-ops`: what only Unix has goes into its
  `modes.rs`, beside what Windows does instead.
- The "Infrastructure Agent Service Test" workflow
  (`.github/workflows/test.infrastructure-agent-service.yaml`) runs the agent
  as a system service on each system it is published for, reporting to a
  stand-in OneUptime on 127.0.0.1 (`StandInOneUptime.py`), for every pull
  request that changes the agent or these checks (#14469):
  - on Windows x64 and on Windows on Arm, `windows/TestMsiUpgrade.ps1`
    installs the MSIs `BuildMsi.sh` builds for two versions, as Intune or
    Configuration Manager does, runs `configure` and `start`, upgrades the
    running agent, refuses the downgrade, `stop`s it and uninstalls it;
  - on Linux (systemd) and macOS (launchd), `TestServiceLifecycle.sh` runs
    the docs' `configure`, `start`, `status`, `logs`, `stop`, `restart` and
    `uninstall`.

  Each checks that the service verifies its secret key and sends reports its
  host's readers filled in: host name, CPU cores, memory and disks. On Linux
  and macOS a report must also describe a program the test starts, whose name
  has blanks, and the disk of `/` as the system does. On Windows a report must
  agree with Windows in each area the documentation names
  (`windows/CompareReport.ps1`). The log shows the report.
- `Tests/Ops/package-repository-e2e.sh` (Docker) publishes two releases with
  `PublishPackageRepository.sh` and runs the docs page's apt and dnf commands
  against the result on Ubuntu and Rocky Linux 8. The "Ops Config Test"
  workflow runs it on every pull request.

Chocolatey is not set up: the community repository moderates every version by
hand, and packing needs `choco` on the Linux runner. The CLI (`@oneuptime/cli`)
stays on npm only. It needs Node.js, so a Homebrew formula for it would depend
on `node`, and winget would need a standalone executable.
