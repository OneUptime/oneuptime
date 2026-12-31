# Iron Bank

[Iron Bank](https://docs-ironbank.dso.mil) is the US Department of Defense's
registry of hardened container images (registry1.dso.mil), run by Platform One.
DoD programs pull images from it instead of from Docker Hub. To be listed, an
image has to be rebuilt by Iron Bank's own pipeline from a project on Repo1
(repo1.dso.mil, Platform One's GitLab), and every finding of Iron Bank's scans
has to be fixed or justified in VAT (vat.dso.mil), its vulnerability tracker.

Each folder here holds exactly the files of one of OneUptime's Iron Bank
projects. Together they are the four OneUptime images the Helm chart runs; the
worker and the telemetry writer run the App's image.

| Folder | Image | Copies the release's | Iron Bank base image | Repo1 project |
| --- | --- | --- | --- | --- |
| [App](App) | the App, Enterprise Edition | `oneuptime/app:enterprise-<version>` | `opensource/debian/debian`: Debian 12 | `dsop/oneuptime/app` |
| [Ingress](Ingress) | the nginx ingress | `oneuptime/nginx:<version>` | `opensource/nginx/nginx-alpine`: nginx 1.30, Alpine 3.24 | `dsop/oneuptime/ingress` |
| [Runner](Runner) | the runner | `oneuptime/runner:<version>` | `opensource/debian/debian`: Debian 12 | `dsop/oneuptime/runner` |
| [Probe](Probe) | the probe | `oneuptime/probe:<version>` | `opensource/debian/debian`: Debian 12 | `dsop/oneuptime/probe` |

Iron Bank's onboarding team picks the final Repo1 paths; keep each manifest's
`name` the same as its path. PostgreSQL, ClickHouse, Valkey and kubectl are
already in Iron Bank, and [values.yaml](values.yaml) runs them from Registry1
with OneUptime's four images ("Installing from Registry1" below).

[Justifications](Justifications) is not pushed to Repo1. It holds, per project,
the findings OneUptime justifies, with the text to give for each in VAT.

## How the images are built

Iron Bank builds each project's Dockerfile without internet access. The image
must start from one of Iron Bank's own images, and anything else the build
reads must be a resource that `hardening_manifest.yaml` pins by digest or
checksum. Iron Bank's pipeline can still reach Alpine's and Debian's package
repositories through its proxy.

So nothing is built from source here. Each manifest pins its image of a
OneUptime release (linux/amd64, on Docker Hub) by digest. Each Dockerfile
copies what that image adds onto an Iron Bank base image of the distribution it
was compiled on. It then installs the same Alpine or Debian packages and sets
the release's environment, user, entrypoint and start command again. Because the
distributions match, what the release compiled runs unchanged: the App's, the
runner's and the probe's Rust binaries, built for Debian 12's C library, and
the ingress's certificate sidecar, a static binary. No Iron Bank image has
Node.js.

`Tests/Ops/IronBankApp.test.js` and `IronBankProjects.test.js` hold each
Dockerfile to the Dockerfile its release is built from (`rust/Dockerfile.app`,
`rust/Dockerfile.runner`, `rust/Dockerfile.probe` and
`packages/Nginx/Dockerfile.tpl`). When one of those changes what its image
sets, those suites say what to change here.

- **App.** It copies the Enterprise Edition's server, `oneuptime`, its health
  check `oneuptime-healthcheck`, the `pg_dump` and `pg_restore` of PostgreSQL
  16, 17 and 18 that database backups run (with the release's `libpq.so.5`),
  and `/usr/src`: the web frontends' built files and pages, the docs, and what
  the App serves at `/install`. It installs `ca-certificates` and the libraries
  the PostgreSQL tools link. Only the Enterprise Edition is on Iron Bank, as a
  "commercial" image. Production use of it needs an Enterprise license
  (`ee/LICENSE`). Without one it runs a 14-day trial, for evaluation. After
  that, SCIM and audit logging stop and enterprise configuration becomes
  read-only, while core monitoring carries on. Activating a license turns the
  enterprise features back on without a restart.
- **Ingress.** It copies the nginx configuration, `run.sh` in `/usr/src` and
  the certificate sidecar, `oneuptime-ingress`, a static binary. Iron Bank's
  nginx image already has nginx 1.30's modules, `njs` included, so this adds
  only `libxml2`, which `njs` links, beside `bash` and `openssl`. It leaves out
  the release's `curl`, which only Docker Compose's status check runs.
  `/usr/src` is copied from a `shipped`
  stage: the release with its test directories (`/usr/src/Common/Tests`,
  `/usr/src/app/Tests`) removed, so that no layer of the image carries them.
  No image runs its tests, and one of Common's test fixtures (an SVG data URI
  with a script in it) is what ClamAV calls phishing. Iron Bank's pipeline
  fails an image on any ClamAV detection.
- **Runner.** It copies the runner, `oneuptime-runner`, kubectl (which the
  release downloads and checks against its sha256), Node.js with npm, and the
  release's CA certificates. It installs the Debian packages the release
  keeps: the tools runbook steps run with (`bash`, `curl`, `git`,
  `openssh-client`, `wget` and archive tools) and `tini`, its entrypoint, and
  the libraries Node.js links (`libatomic1`, `libstdc++6`).
- **Probe.** It copies the probe's one binary, `/usr/local/bin/oneuptime`,
  its health check `/usr/local/bin/oneuptime-healthcheck`,
  `/usr/local/bin/oneuptime-network-rights`, which starts the probe, `fping`,
  which the release builds from its source, and the release's CA certificates. It
  installs the Debian packages with what the release, which is on distroless,
  starts and loads: the network tools (`iputils-ping`, `tcpdump`, `traceroute`),
  `netbase`, whose `/etc/protocols` `fping` reads, and Kerberos (`libgssapi-krb5-2`) for SQL Server monitors that sign in with
  Windows Integrated Authentication. It has no browser and no ODBC driver:
  synthetic browser checks run in `oneuptime/browser-runner` (see below), and
  the probe reads SQL Server without one. `oneuptime-network-rights` keeps
  `cap_net_raw` and `cap_net_bind_service` and hands them on to the probe, which
  runs as 65532 as its release does.

### Running as root

Iron Bank asks for a justification for an image that runs as root. The App
and the runner run as user 1000, and the probe as user 65532, as their
releases do. The ingress runs as root, as its release does: its start script
renders nginx's configuration into `/etc/nginx/conf.d` and provisions
certificates, then starts nginx, whose worker processes run as the `nginx`
user, as with the official nginx image. The Helm chart runs it as user 101 from
the start, with no capabilities and a read-only root file system, where it
renders its configuration into `/tmp`.

`Scripts/IronBank/lint.sh` accepts root only where the workflow allows it: for
the ingress alone.

`Scripts/IronBank/PinRelease.js` moves a project to another release. It
updates the tag, the version label, the resource's digest, the release stage,
`APP_VERSION`, `GIT_SHA` and the revision label together, from the release's
image on Docker Hub:

```bash
node Scripts/IronBank/PinRelease.js --project Probe --version <version>
```

It refuses, pinning and with `--check`, a release whose own start command
runs another file than the project's Dockerfile does. The App's and the
Probe's Dockerfiles start the Rust binary `/usr/local/bin/oneuptime` (the
probe's with `--role probe`), and the Runner's
`/usr/local/bin/oneuptime-runner`. A release whose images are Node.js ones, as
every release up to 18.7.2 is, starts `Index.js` instead, so it cannot be
pinned under these Dockerfiles. The App, the runner and the probe move to the
first release built from `rust/Dockerfile.app`, `rust/Dockerfile.runner` and
`rust/Dockerfile.probe` once it is published (#13761), and the ingress to the
first whose image has `oneuptime-ingress` (#14284). A pull request's preflight
checks and builds the committed pins, so when a change to the Dockerfiles
needs a newer release than they name, move all four projects to it as soon as
it is published.

## What CI does: the Iron Bank Preflight workflow

[`.github/workflows/iron-bank.yml`](../.github/workflows/iron-bank.yml) runs
daily, on pull requests that change `IronBank/` or `Scripts/IronBank/`, and by
hand (Actions → Iron Bank Preflight → Run workflow, optionally with a
version). It runs one job per project, and does to each what Iron Bank will
do, so the findings are known before a merge request reaches Repo1:

1. Pins the project to the latest published release, or the one asked for. On
   a pull request, it instead checks that the committed pin matches the release
   on Docker Hub.
2. Runs `Tests/Ops/IronBank*.test.js`.
3. Lints the project with Iron Bank's own schema and semgrep rules, fetched
   from Repo1 (`Scripts/IronBank/lint.sh`).
4. With Registry1 credentials, it also:
   - fetches the manifest's resources as Iron Bank's pipeline does;
   - builds the image on Iron Bank's base image with the manifest's labels;
   - for the App, checks it is the Enterprise Edition and boots it with
     PostgreSQL, ClickHouse and Valkey, under the release's own
     `Tests/Ops/AppImageRuntime.test.js`, run in a checkout of its tag: a
     newer suite checks what newer images add;
   - runs each image's smoke test (`Scripts/IronBank/smoke_test.sh`): the
     App's binaries and its PostgreSQL tools run, nginx loads its
     configuration and the certificate sidecar runs, the runner's and the
     probe's binaries and tools run, the App and the runner run as 1000, and
     the probe as 65532;
   - scans the image and its base image with Grype and Trivy, and its files
     with ClamAV.
5. Writes the findings into the run's summary (`Scripts/IronBank/NewFindings.js`).
   Each finding is sorted into one of three groups:
   - **inherited**: the base image has it too, so Iron Bank answers for it;
   - **justified**: it is in `Justifications/<Project>.yaml`;
   - **new**: it needs a fix in the release, or a justification.

   A new high or critical finding fails the App's and the ingress's jobs. The
   runner's and the probe's report theirs with a warning for now, because they
   have hundreds to work through: remove `report_only` from the workflow's
   matrix once they are dealt with. Each job uploads an artifact,
   `iron-bank-<Project>-<version>`, holding `repo1/` (the files to push) and
   `scans/` (the reports).

Registry1 credentials are two repository secrets, `REGISTRY1_USERNAME` and
`REGISTRY1_PASSWORD`. Use a Registry1 robot account: open a "Robot Account"
issue in [dccscr](https://repo1.dso.mil/dsop/dccscr/-/issues/new), and Iron
Bank emails the credentials. Without the secrets, the workflow runs steps 1 to
3 and warns.

One more job, **Install the chart from Iron Bank's images**, builds all four
images under the names they will have on Registry1, and installs the Helm chart
with [values.yaml](values.yaml) on a KinD cluster, on Iron Bank's own PostgreSQL,
ClickHouse and Valkey (`HelmChart/Tests/suites/iron-bank-install.sh`). It fails
when a workload does not become ready or restarts, when OneUptime's schema does
not reach a database, when a metric does not reach its rollup, or when ClickHouse
refuses something OneUptime sends as beyond its version. KinD's volumes take no
`fsGroup`, so that part of the values is checked by what the chart renders
(`suites/iron-bank.sh`), and first meets real storage on a customer's cluster.

## Installing from Registry1

[values.yaml](values.yaml) runs every image the chart runs by default from
Registry1. OneUptime's four images are there once Iron Bank has approved them.

```bash
kubectl create namespace oneuptime
```

```bash
kubectl create secret docker-registry registry1 --namespace oneuptime --docker-server=registry1.dso.mil --docker-username=<Registry1 username> --docker-password=<Registry1 CLI secret>
```

```bash
helm install oneuptime oneuptime/oneuptime --namespace oneuptime -f values.yaml
```

What differs from a stock install:

| | Stock install | With these values |
| --- | --- | --- |
| PostgreSQL | `postgres:latest` | `opensource/postgres/postgresql:17.11`, as user 1001 |
| ClickHouse | `clickhouse/clickhouse-server:26.8.80.15` | `opensource/clickhouse:26.3.20.7`, as user 998: older than OneUptime supports, see below |
| Valkey | `valkey/valkey:9.1-alpine` | `opensource/valkey-io/valkey:9.1.3`, as user 1001 |
| kubectl, for the chart's kubectl Jobs: the hook that grows a volume, the cleanup CronJobs (off by default) and others | the Runner image, `oneuptime/runner:<version>` | `opensource/kubernetes/kubectl:v1.36.6` |
| `helm test` | runs `oneuptime/test` | off: that image is not on Iron Bank |
| Probe's browser runner (`probes.one.browserRunner`) | runs `oneuptime/browser-runner` sidecar for synthetic browser checks | off: `oneuptime/browser-runner` has no Iron Bank project yet (HTTP, TCP, ping, SSL, SNMP and agentless monitors run on the probe without it) |
| TLS key exchange the ingress offers (`nginx.sslEcdhCurve`) | post-quantum hybrid ML-KEM groups first, then X25519, P-256, P-384 and P-521 | X25519, P-256, P-384 and P-521: Iron Bank's nginx links an OpenSSL without ML-KEM |

- **For new installs.** An existing install's data cannot move onto these
  images: ClickHouse does not support going back from 26.8 to 26.3, and
  PostgreSQL's data directory belongs to one major version.
- **OneUptime's images can be older than the chart.** Iron Bank publishes each
  release after its review, so these values may run an earlier release than
  the chart's. Before 18.5.0, OneUptime's processes exited when PostgreSQL did
  not answer as they started, so the chart gives the pods of an image that old
  an init container, `wait-for-postgres`, that waits for it first.
- **ClickHouse is older than OneUptime supports.** The newest one on Iron Bank is
  26.3 (looked up on 30 December 2026). ClickHouse itself still fixes 26.3, a
  version with long-term support, but the oldest version
  [OneUptime supports](https://oneuptime.com/docs/installation/upgrading#supported-versions)
  is 26.7. OneUptime Health lists it as something to fix, from OneUptime 18.5.0
  on. The install job above shows OneUptime's schema, its background jobs and a
  metric's way to its rollup work on 26.3. It does not send telemetry through
  OneUptime's ingest or run its dashboards there, and OneUptime's other tests run
  on 26.8. We do not know when Iron Bank will have a newer ClickHouse.
- **A supported ClickHouse** takes an image from outside Iron Bank: check that you
  may run one. Copy the stock install's image from the table above to your
  registry, set `image.overrides.clickhouse` to that copy, and leave the rest of
  the file as it is. Do it before the first install if you can: 26.8 also starts
  on the data 26.3 wrote, but there is no way back. Or run ClickHouse 26.7 or
  newer yourself, and connect it with
  [`externalClickhouse`](../HelmChart/Public/oneuptime/docs/databases.md#clickhouse).
- **What the chart leaves off by default is not moved.** Turning on `home`,
  `pgbouncer`, `vllm`, `sipVoiceGateway` or the ClickHouse Keeper pulls from
  Docker Hub unless you give `image.overrides` an image for it. The SIP Voice
  Gateway (`oneuptime/sip-voice-gateway`) has no Iron Bank project yet.
- **Your own registry.** Each reference in `image.overrides` is used as written,
  so `global.imageRegistry` does not move them. To mirror Registry1, replace
  `registry1.dso.mil/ironbank` in the file with your mirror's path.
- **Valkey's persistence** is off by default. To turn it on, also add `dir /data`
  to `valkey.commonConfiguration`: Iron Bank's image works in `/home/data`, and
  the chart mounts the volume at `/data`.

## Shipping a release to Iron Bank

For each project:

1. Take the `iron-bank-<Project>-<version>` artifact of a green run for the
   release. The daily run checks the latest release; run the workflow by hand
   for another one.
2. Fix or justify every new finding. A justification is written in VAT. Add
   the same text to `Justifications/<Project>.yaml`, so later runs count the
   finding as answered.
3. Push the contents of `repo1/` to a feature branch of the Repo1 project, and
   open a merge request to `development`. Iron Bank's pipeline runs on it.
   Give VAT the text in `Justifications/<Project>.yaml`, justify anything its
   scans add, then add the `Status::Review` label to the project's issue.
4. Iron Bank's Container Hardening Team reviews the image and the
   justifications. Once the image is merged to `master`, Iron Bank publishes it
   at `registry1.dso.mil/ironbank/oneuptime/<image>:<version>`.

Each base image's tag (`BASE_TAG`) moves on Repo1 through Renovate (each
project's `renovate.json`). When Renovate moves it, update it here too:
`IronBankProjects.test.js` expects the Dockerfile and the manifest to agree.

The ingress's `BASE_TAG` is also the nginx the Iron Bank ingress runs, because
the image is built on Iron Bank's nginx-alpine, not on the release's nginx.
`NginxVersion.test.js` holds it to the release's nginx line, and to the first
nginx release that fixes nginx's published vulnerabilities. Until Iron Bank
publishes that release, `IRON_BANK_NGINX_WAITING` in that test names the tag
the ingress stays on and the issue that tracks it. For example, Iron Bank's
nginx-alpine was still at 1.30.3 when the release moved to 1.30.7 (#9844).

## Onboarding, once

1. Create a Platform One account (login.dso.mil).
2. Submit the "Platform One Iron Bank Onboarding Requests" form
   ([forms.osi.apps.mil/r/s8rtWD1eCP](https://forms.osi.apps.mil/r/s8rtWD1eCP);
   the older form linked from
   [Onboarding Services](https://docs-ironbank.dso.mil/reference/cso/customer-services-and-onboarding/)
   points there), choosing "Vendor & Contributor Onboarding". It asks for:
   - a main point of contact and a technical one (the technical one by their
     Platform One username);
   - a **Government point of contact**: a DoD military or civilian user (not a
     contractor) who will use or support OneUptime and can validate the mission
     need. This person does not have to fund it, but Iron Bank requires one: they
     give the initial approval, and are the one requesting the onboarding
     ([dccscr #6531](https://repo1.dso.mil/dsop/dccscr/-/work_items/6531)).

   It also asks for commitments: public images and scan results, updates on
   the day of each release, timely justifications, and builds and runs without
   internet access.
3. Iron Bank's onboarding team creates the project on Repo1, emails the
   contacts, and assigns an initial issue to the engineers. Its onboarding
   checklist (the dccscr "Onboarding" template) mentions a quote, but Iron Bank
   says there is currently no cost to onboard or host an application (same
   issue).
4. Keep the maintainers in each `hardening_manifest.yaml` the same as the
   engineers the onboarding request names, by their Repo1 usernames.
5. Push the first feature branch. Then open a "VAT Pipeline Access Request" in
   dccscr: the pipeline fails at lint until the onboarding team approves the
   project.
6. After a green feature-branch pipeline, open a "VAT User Access Request" in
   dccscr. It gives write access to VAT, which you need to justify findings.
7. Request the robot account for CI (above).

For questions, comment on the project's issue (add
`/cc @ironbank-notifications/onboarding` if nobody answers). Iron Bank also
runs a working session, "IB Weekly", every Wednesday from 16:00 to 17:00
Eastern. Registration is linked from the project's initial issue.
